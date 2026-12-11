//! Starts built plugins with no Discord and reports the ones that fail.
//!
//! `plugin-harness <libstand_in.so> <events> <plugins dir> <host>` starts
//! every `.wasm` in the folder as `host` (android, ios, linux, macos or
//! windows), each in a process of its own since the runtime starts once per
//! process, as many at a time as there are cores. `<events>` is what `sigscan
//! <binary> events` prints for the Discord build the plugins should run on, and
//! the stand-in plays that build's gateway. A plugin passes when it ends up on,
//! or unsupported on `host` by its own manifest. One that is on is then turned
//! off, which must take back everything it registered, and on again, which
//! must repeat the calls of its first start. Exits 1 when one fails, after
//! printing what it asked of the platform.
//!
//! With a plugin's name as a fifth argument it starts that plugin alone and
//! prints every platform call it made.

mod calls;
mod recorder;

use std::{
   collections::BTreeMap,
   env,
   ffi::{
      CStr,
      CString,
      c_void,
   },
   fs,
   num::NonZero,
   path::Path,
   process::{
      Command,
      ExitCode,
   },
   sync::{
      Mutex,
      PoisonError,
      atomic::{
         AtomicUsize,
         Ordering,
      },
   },
   thread,
   time::Duration,
};

use misstep::{
   OptionExt,
   ResultExt,
   bail,
   report,
};
use phoenix_runtime::{
   Code,
   Plugin,
   PluginState,
   wasm::session::settle,
};
use phoenix_sigs::registry::{
   GatewayEntry,
   GatewayRegistry,
};

use crate::recorder::{
   Host,
   RECORDER,
};

type Events = unsafe extern "C" fn(*const u8, usize) -> *const usize;

/// The words of one `{name_ptr, name_len, handler}` registry record.
const RECORD: usize = 3;

const SETTLE: Duration = Duration::from_secs(10);

const USAGE: &str = "usage: plugin-harness <libstand_in.so> <events> <plugins dir> <host> [plugin]";

fn main() -> misstep::Result<ExitCode> {
   misstep::install_panic_hook();
   let args = env::args().skip(1).collect::<Vec<String>>();
   match args.as_slice() {
      [_, _, plugins, host] => every(&args, Path::new(plugins), host),
      [stand_in, events, plugins, host, name] => {
         let host = host.parse::<Host>().ok().context(USAGE)?;
         one(
            Path::new(stand_in),
            Path::new(events),
            Path::new(plugins),
            host,
            name,
         )
      },
      _ => bail!("{USAGE}"),
   }
}

/// Starts each plugin in `plugins` in a child process and counts how they end.
fn every(args: &[String], plugins: &Path, host: &str) -> misstep::Result<ExitCode> {
   let mut names = fs::read_dir(plugins)
      .with_context(|| format!("{}", plugins.display()))?
      .filter_map(|entry| {
         let path = entry.ok()?.path();
         (path.extension()? == "wasm").then(|| path.file_stem()?.to_str().map(str::to_owned))?
      })
      .collect::<Vec<String>>();
   names.sort();

   let this = env::current_exe()?;
   let next = AtomicUsize::new(0);
   let ran = Mutex::new(BTreeMap::new());
   thread::scope(|scope| {
      for _ in 0..thread::available_parallelism().map_or(1, NonZero::get) {
         scope.spawn(|| {
            while let Some(name) = names.get(next.fetch_add(1, Ordering::Relaxed)) {
               let child = Command::new(&this).args(args).arg(name).output();
               ran.lock()
                  .unwrap_or_else(PoisonError::into_inner)
                  .insert(name, child);
            }
         });
      }
   });

   let (mut on, mut unsupported, mut failed) = (0, 0, 0);
   for (name, child) in ran.into_inner().unwrap_or_else(PoisonError::into_inner) {
      let child = child.context("starting a child")?;
      let trace = String::from_utf8_lossy(&child.stdout);
      match (child.status.success(), trace.lines().last()) {
         (true, Some("on")) => on += 1,
         (true, Some("unsupported")) => unsupported += 1,
         _ => {
            failed += 1;
            println!("{name} as {host}:");
            for line in trace
               .lines()
               .chain(String::from_utf8_lossy(&child.stderr).lines())
            {
               println!("   {line}");
            }
         },
      }
   }
   println!("{host}: {on} on, {unsupported} unsupported, {failed} failed");
   Ok(if failed == 0 {
      ExitCode::SUCCESS
   } else {
      ExitCode::FAILURE
   })
}

/// Starts plugin `name` as `host` and prints what it did, ending with how it
/// ended up.
fn one(
   stand_in: &Path,
   events: &Path,
   plugins: &Path,
   host: Host,
   name: &str,
) -> misstep::Result<ExitCode> {
   let names = fs::read_to_string(events).with_context(|| format!("{}", events.display()))?;
   let registry = gateway(stand_in, &names)?;
   let component = plugins.join(format!("{name}.wasm"));
   let bytes = fs::read(&component).with_context(|| format!("{}", component.display()))?;
   let home = env::temp_dir().join(format!("sunbird-harness-{}", std::process::id()));

   RECORDER.run_as(host).map_err(misstep::Report::msg)?;
   let image = phoenix_runtime::target().map_err(|err| report!("target: {err}"))?;
   let registry =
      phoenix_runtime::hook_walked(&image, registry).map_err(|err| report!("hook: {err}"))?;
   let bundled = vec![Plugin {
      name: name.to_owned(),
      code: Code::Wasm(bytes),
   }];
   phoenix_runtime::start_hooked(&RECORDER, image, registry, home.clone(), bundled)
      .map_err(|err| report!("start: {err}"))?;
   wait()?;
   // A plugin that is off by default starts only once the user turns it on.
   phoenix_runtime::set_enabled(name, true);
   wait()?;

   let outcome = outcome(name)?;
   let _ = fs::remove_dir_all(home);
   for line in RECORDER.trace() {
      println!("{line}");
   }
   match outcome {
      Ok(ended) => {
         println!("{ended}");
         Ok(ExitCode::SUCCESS)
      },
      Err(broken) => {
         println!("failed: {broken}");
         Ok(ExitCode::FAILURE)
      },
   }
}

/// How the started plugin `name` ended up, `on` or `unsupported`, or the rule
/// it broke. A plugin that is on is also turned off and on again: off, it
/// must have taken back everything it registered with the platform, and on
/// again it must make the calls its first start made.
fn outcome(name: &str) -> misstep::Result<Result<&'static str, String>> {
   match state(name)? {
      PluginState::On => {},
      PluginState::Unsupported { .. } => return Ok(Ok("unsupported")),
      PluginState::Off => return Ok(Err("it stayed off".to_owned())),
      PluginState::Failed(message) => return Ok(Err(message)),
   }
   let first = calls();

   phoenix_runtime::set_enabled(name, false);
   wait()?;
   let kept = RECORDER.kept();
   if !kept.is_empty() {
      return Ok(Err(format!("turned off, it still held {kept:?}")));
   }
   let stopped = calls().len();

   phoenix_runtime::set_enabled(name, true);
   wait()?;
   if let PluginState::Failed(message) = state(name)? {
      return Ok(Err(format!("turned on again: {message}")));
   }
   let again = calls().split_off(stopped);
   if again != first {
      return Ok(Err(format!(
         "turned on again, it called {again:?} where its first start called {first:?}"
      )));
   }
   Ok(Ok("on"))
}

fn state(name: &str) -> misstep::Result<PluginState> {
   phoenix_runtime::plugins()
      .into_iter()
      .find(|plugin| plugin.name == name)
      .map(|plugin| plugin.state)
      .context("the runtime did not list the plugin")
}

/// The platform calls made so far, by name.
fn calls() -> Vec<String> {
   RECORDER
      .trace()
      .iter()
      .filter_map(|line| line.split(' ').next().map(str::to_owned))
      .collect()
}

fn wait() -> misstep::Result<()> {
   if !settle(SETTLE) {
      bail!("the plugin was still running after {SETTLE:?}");
   }
   Ok(())
}

/// Loads the stand-in with one registry record per line of `names`.
fn gateway(stand_in: &Path, names: &str) -> misstep::Result<GatewayRegistry> {
   let path = stand_in
      .canonicalize()
      .with_context(|| format!("{}", stand_in.display()))?;
   let name = CString::new(path.as_os_str().as_encoded_bytes())?;
   // SAFETY: `name` is a NUL-terminated path, and the library stays loaded.
   let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) };
   if handle.is_null() {
      // SAFETY: dlerror returns a NUL-terminated message after a failed dlopen.
      let message = unsafe { CStr::from_ptr(libc::dlerror()) }.to_string_lossy();
      bail!("dlopen {}: {message}", path.display());
   }
   // SAFETY: `handle` is a loaded library and the name is NUL-terminated.
   let symbol = unsafe { libc::dlsym(handle, c"stand_in_gateway_events".as_ptr()) };
   if symbol.is_null() {
      bail!("{} has no stand_in_gateway_events", path.display());
   }
   // SAFETY: the stand-in exports the symbol with this signature.
   let events = unsafe { std::mem::transmute::<*mut c_void, Events>(symbol) };
   // SAFETY: `names` is live for the call, and the stand-in copies it.
   let table = unsafe { events(names.as_ptr(), names.len()) };
   let entries = names
      .lines()
      .filter(|name| !name.is_empty())
      .enumerate()
      .map(|(at, name)| {
         // SAFETY: the stand-in returned one leaked record of `RECORD` words
         // per name.
         let record = unsafe { table.add(at * RECORD) };
         GatewayEntry {
            name:    name.to_owned(),
            slots:   vec![record as usize],
            // SAFETY: as above, and the handler is the record's last word.
            handler: unsafe { *record.add(RECORD - 1) },
         }
      })
      .collect();
   Ok(GatewayRegistry::from_entries(entries))
}
