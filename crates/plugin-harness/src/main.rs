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
//!
//! `plugin-harness contract <command>` reads a real client's answer to
//! libdiscord's `<command>` on stdin and checks it against the reply the
//! harness's Discord plays. It prints the fields the client sends that the
//! harness lacks, and exits 1 when the answer no longer fits.

use std::{
   collections::BTreeMap,
   env,
   fs,
   io::{
      self,
      Read as _,
   },
   num::NonZero,
   path::{
      Path,
      PathBuf,
   },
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
};

use misstep::{
   OptionExt,
   ResultExt,
   bail,
};
use phoenix_runtime::PluginState;
use plugin_harness::{
   Host,
   Paths,
   Reply,
   Session,
};

const USAGE: &str = "usage: plugin-harness <libstand_in.so> <events> <plugins dir> <host> \
                     [plugin]\n       plugin-harness contract <command>";

fn main() -> misstep::Result<ExitCode> {
   misstep::install_panic_hook();
   let args = env::args().skip(1).collect::<Vec<String>>();
   match args.as_slice() {
      [contract, command] if contract == "contract" => check(command),
      [_, _, plugins, host] => every(&args, Path::new(plugins), host),
      [stand_in, events, plugins, host, name] => {
         let host = host.parse::<Host>().ok().context(USAGE)?;
         let paths = Paths {
            stand_in: PathBuf::from(stand_in),
            events:   PathBuf::from(events),
            plugins:  PathBuf::from(plugins),
         };
         one(&paths, host, name)
      },
      _ => bail!("{USAGE}"),
   }
}

/// Checks the answer to `command` on stdin against the harness's reply.
fn check(command: &str) -> misstep::Result<ExitCode> {
   let reply = command.parse::<Reply>().ok().context(USAGE)?;
   let mut answer = String::new();
   io::stdin().read_to_string(&mut answer)?;

   match reply.check(&answer) {
      Ok(extra) => {
         for field in extra {
            println!("{command} also sends {field}");
         }
         Ok(ExitCode::SUCCESS)
      },
      Err(err) => {
         // Any other message of serde's can quote the answer.
         let message = err.to_string();
         let what = message
            .split(" at line ")
            .next()
            .filter(|what| what.starts_with("missing field"))
            .map_or_else(|| format!("{:?}", err.classify()), str::to_owned);
         println!("{command} no longer fits: {what} (column {})", err.column());
         Ok(ExitCode::FAILURE)
      },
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
fn one(paths: &Paths, host: Host, name: &str) -> misstep::Result<ExitCode> {
   let session = Session::start(paths, host, name)?;
   let outcome = outcome(&session)?;
   for line in session.trace() {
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

/// How the started plugin ended up, `on` or `unsupported`, or the rule it
/// broke. A plugin that is on is also turned off and on again: off, it must
/// have taken back everything it registered with the platform, and on again
/// it must make the calls its first start made.
fn outcome(session: &Session) -> misstep::Result<Result<&'static str, String>> {
   match session.state()? {
      PluginState::On => {},
      PluginState::Unsupported { .. } => return Ok(Ok("unsupported")),
      PluginState::Off => return Ok(Err("it stayed off".to_owned())),
      PluginState::Failed(message) => return Ok(Err(message)),
   }
   let calls = || {
      session
         .trace()
         .iter()
         .filter_map(|line| line.split(' ').next().map(str::to_owned))
         .collect::<Vec<String>>()
   };
   let first = calls();

   session.turn(false)?;
   let kept = session.kept();
   if !kept.is_empty() {
      return Ok(Err(format!("turned off, it still held {kept:?}")));
   }
   let stopped = calls().len();

   session.turn(true)?;
   if let PluginState::Failed(message) = session.state()? {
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
