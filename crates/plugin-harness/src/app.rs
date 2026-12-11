//! A started plugin as its tests drive it.

use std::{
   env,
   process::Command,
   thread,
   time::{
      Duration,
      SystemTime,
      UNIX_EPOCH,
   },
};

use phoenix_runtime::{
   Chosen,
   CommandOutcome,
   Decoration,
   Gesture,
   Look,
   MenuTarget,
   MountSlot,
   PageEvent,
   PageKind,
   PageNode,
   PageSpec,
   PluginState,
   Rendered,
   Tweak,
   arguments::Input,
   discord::{
      self,
      RequestAction,
   },
   wasm::commands,
};
use serde::{
   Deserialize,
   Serialize,
};

use crate::{
   discord::Discord,
   recorder::{
      ACCOUNT,
      Host,
      RECORDER,
   },
   session::{
      Paths,
      Session,
   },
};

/// How long a picker with an answer waiting may take to show.
const PICKER: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(10);
/// How long a picker's answer takes to get back to the plugin.
const ANSWER: Duration = Duration::from_millis(100);

/// Names the client a child process runs a scenario as.
const AS: &str = "SUNBIRD_TEST_HOST";

/// An HTTP method of Discord's API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
   Get,
   Post,
   Put,
   Patch,
   Delete,
}

/// A request to Discord's API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Api {
   DeleteMessage {
      channel: u64,
      message: u64,
   },
   SendMessage {
      channel: u64,
      content: String,
   },
   /// The account's reaction added to a message, a super reaction when
   /// `burst`.
   React {
      channel: u64,
      message: u64,
      emoji:   String,
      burst:   bool,
   },
   /// The account's notification settings for a server.
   GuildSettings {
      server:            u64,
      muted:             bool,
      suppress_everyone: bool,
   },
   /// The runtime's own read of the account's favorite GIFs.
   FavoriteGifs,
   /// A message's flags edited to hide its embeds, or to show them again.
   SuppressEmbeds {
      channel:    u64,
      message:    u64,
      suppressed: bool,
   },
   /// One with no name here yet.
   Other {
      method: Method,
      path:   String,
   },
}

impl Api {
   pub(crate) fn parse(method: &str, path: &str, body: &[u8]) -> Option<Self> {
      #[derive(Deserialize)]
      struct Flags {
         flags: u64,
      }
      #[derive(Deserialize)]
      struct Notifications {
         muted:             bool,
         suppress_everyone: bool,
      }
      #[derive(Deserialize)]
      struct Sent {
         content: String,
      }

      let method = match method {
         "GET" => Method::Get,
         "POST" => Method::Post,
         "PUT" => Method::Put,
         "PATCH" => Method::Patch,
         "DELETE" => Method::Delete,
         _ => return None,
      };
      let parts = path.trim_matches('/').split('/').collect::<Vec<&str>>();
      if let (Method::Delete, ["channels", channel, "messages", message]) = (method, &parts[..])
         && let (Ok(channel), Ok(message)) = (channel.parse(), message.parse())
      {
         return Some(Self::DeleteMessage { channel, message });
      }
      if let (Method::Patch, ["channels", channel, "messages", message]) = (method, &parts[..])
         && let (Ok(channel), Ok(message)) = (channel.parse(), message.parse())
         && let Ok(edit) = serde_json::from_slice::<Flags>(body)
      {
         return Some(Self::SuppressEmbeds {
            channel,
            message,
            suppressed: edit.flags & SUPPRESS_EMBEDS != 0,
         });
      }
      if method == Method::Put
         && let [
            "channels",
            channel,
            "messages",
            message,
            "reactions",
            emoji,
            mine,
         ] = &parts[..]
         && let (Ok(channel), Ok(message)) = (channel.parse(), message.parse())
         && let Some(emoji) = unescaped(emoji)
      {
         return Some(Self::React {
            channel,
            message,
            emoji,
            burst: mine.ends_with("?type=1"),
         });
      }
      if let (Method::Post, ["channels", channel, "messages"]) = (method, &parts[..])
         && let Ok(channel) = channel.parse()
         && let Ok(sent) = serde_json::from_slice::<Sent>(body)
      {
         return Some(Self::SendMessage {
            channel,
            content: sent.content,
         });
      }
      if let (Method::Patch, ["users", "@me", "guilds", server, "settings"]) = (method, &parts[..])
         && let Ok(server) = server.parse()
         && let Ok(set) = serde_json::from_slice::<Notifications>(body)
      {
         return Some(Self::GuildSettings {
            server,
            muted: set.muted,
            suppress_everyone: set.suppress_everyone,
         });
      }
      if (method, &parts[..]) == (Method::Get, &["users", "@me", "settings-proto", "2"]) {
         return Some(Self::FavoriteGifs);
      }
      Some(Self::Other {
         method,
         path: path.to_owned(),
      })
   }
}

/// `text` with its `%XX` escapes read back.
fn unescaped(text: &str) -> Option<String> {
   let mut bytes = Vec::with_capacity(text.len());
   let mut rest = text.as_bytes();
   while let [first, tail @ ..] = rest {
      if *first == b'%' {
         let (hex, after) = tail.split_at_checked(2)?;
         bytes.push(u8::from_str_radix(str::from_utf8(hex).ok()?, 16).ok()?);
         rest = after;
      } else {
         bytes.push(*first);
         rest = tail;
      }
   }
   String::from_utf8(bytes).ok()
}

/// `time` as Discord writes one, `2026-01-02T03:04:05.000000+00:00`.
fn timestamp(time: SystemTime) -> String {
   let seconds = time
      .duration_since(UNIX_EPOCH)
      .map_or(0, |since| since.as_secs());
   // Days to a civil date, after Howard Hinnant's `civil_from_days`.
   let days = seconds / 86_400 + 719_468;
   let (era, day_of_era) = (days / 146_097, days % 146_097);
   let year_of_era =
      (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
   let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
   let shifted = (5 * day_of_year + 2) / 153;
   let day = day_of_year - (153 * shifted + 2) / 5 + 1;
   let month = if shifted < 10 {
      shifted + 3
   } else {
      shifted - 9
   };
   let year = year_of_era + era * 400 + u64::from(month <= 2);
   let clock = seconds % 86_400;
   format!(
      "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000000+00:00",
      clock / 3600,
      clock % 3600 / 60,
      clock % 60
   )
}

/// This device's voice session.
const SESSION: &str = "session";

/// Something the gateway tells the client that is no message.
#[derive(Clone, Copy, Debug)]
pub enum Change {
   /// The gateway session starts, which names the account and this
   /// device's voice session.
   SignedIn,
   /// `user` joins voice channel `channel`, or leaves voice with `None`.
   Voice { user: u64, channel: Option<u64> },
   /// `user` is in voice channel `channel` with their microphone muted.
   VoiceMuted { user: u64, channel: u64 },
   /// The account joined server `server`, `ago` before now.
   Joined { server: u64, ago: Duration },
   /// Channel `channel` appears, marked age-restricted.
   AgeRestricted { channel: u64 },
   /// `user` starts typing in `channel`.
   Typing { user: u64, channel: u64 },
   /// The account blocks `user`.
   Blocked { user: u64 },
   /// The account ignores `user`.
   Ignored { user: u64 },
   /// The account no longer blocks or ignores `user`.
   Forgiven { user: u64 },
}

#[derive(Serialize)]
struct VoiceState {
   #[serde(rename = "user_id")]
   user:    String,
   #[serde(rename = "channel_id")]
   channel: Option<String>,
   #[serde(rename = "session_id")]
   session: &'static str,
   #[serde(rename = "self_mute")]
   muted:   bool,
}

#[derive(Serialize)]
struct JoinedGuild {
   id:        String,
   joined_at: String,
   owner_id:  String,
}

#[derive(Serialize)]
struct NewChannel {
   id:   String,
   nsfw: bool,
}

#[derive(Serialize)]
struct TypingStart {
   #[serde(rename = "user_id")]
   user:    String,
   #[serde(rename = "channel_id")]
   channel: String,
}

#[derive(Serialize)]
struct Ready {
   user:       ReadyUser,
   session_id: &'static str,
}

#[derive(Serialize)]
struct ReadyUser {
   id: String,
}

#[derive(Serialize)]
struct RelationshipChange {
   id:           String,
   r#type:       u8,
   user_ignored: bool,
}

impl Change {
   /// The gateway frame that carries it.
   fn frame(self) -> String {
      let relationship = |user: u64, kind, user_ignored| {
         serde_json::to_string(&RelationshipChange {
            id: user.to_string(),
            r#type: kind,
            user_ignored,
         })
      };
      let voice = |user: u64, channel: Option<u64>, muted| {
         serde_json::to_string(&VoiceState {
            user: user.to_string(),
            channel: channel.map(|channel| channel.to_string()),
            session: SESSION,
            muted,
         })
      };
      let (event, data) = match self {
         Self::SignedIn => {
            let ready = Ready {
               user:       ReadyUser {
                  id: ACCOUNT.to_string(),
               },
               session_id: SESSION,
            };
            ("READY", serde_json::to_string(&ready))
         },
         Self::Voice { user, channel } => ("VOICE_STATE_UPDATE", voice(user, channel, false)),
         Self::VoiceMuted { user, channel } => {
            ("VOICE_STATE_UPDATE", voice(user, Some(channel), true))
         },
         Self::Joined { server, ago } => {
            let guild = JoinedGuild {
               id:        server.to_string(),
               joined_at: timestamp(SystemTime::now() - ago),
               owner_id:  (ACCOUNT + 1).to_string(),
            };
            ("GUILD_CREATE", serde_json::to_string(&guild))
         },
         Self::AgeRestricted { channel } => {
            let channel = NewChannel {
               id:   channel.to_string(),
               nsfw: true,
            };
            ("CHANNEL_CREATE", serde_json::to_string(&channel))
         },
         Self::Typing { user, channel } => {
            let typing = TypingStart {
               user:    user.to_string(),
               channel: channel.to_string(),
            };
            ("TYPING_START", serde_json::to_string(&typing))
         },
         Self::Blocked { user } => ("RELATIONSHIP_ADD", relationship(user, 2, false)),
         Self::Ignored { user } => ("RELATIONSHIP_ADD", relationship(user, 0, true)),
         Self::Forgiven { user } => ("RELATIONSHIP_REMOVE", relationship(user, 0, false)),
      };
      let data = data.expect("a change's fields are strings, numbers and bools");
      format!(r#"{{"t":"{event}","d":{data}}}"#)
   }
}

/// What a plugin draws above the account's own panel.
#[derive(Debug, PartialEq, Eq)]
pub struct Panel {
   pub title:    String,
   pub subtitle: String,
}

/// A gateway event Discord sends about a message.
#[derive(Clone, Copy, Debug)]
pub enum Event {
   MessageCreate,
   MessageUpdate,
   MessageDelete,
}

impl Event {
   const fn name(self) -> &'static str {
      match self {
         Self::MessageCreate => "MESSAGE_CREATE",
         Self::MessageUpdate => "MESSAGE_UPDATE",
         Self::MessageDelete => "MESSAGE_DELETE",
      }
   }
}

const SUPPRESS_EMBEDS: u64 = 1 << 2;
const SUPPRESS_NOTIFICATIONS: u64 = 1 << 12;

#[derive(Serialize, Deserialize)]
struct Reference {
   message_id: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Mentions {
   replied_user: bool,
}

#[derive(Serialize, Deserialize)]
struct Upload {
   filename: String,
}

/// Something the client tells Discord by itself, with no message sent.
#[derive(Clone, Copy, Debug)]
pub enum Routine {
   /// The account is typing in the open channel.
   Typing,
   /// Batched usage events.
   Analytics,
   /// Performance and error counters.
   Metrics,
}

/// A message the account is about to send, as its client posts one.
#[derive(Serialize)]
pub struct Draft {
   content:           String,
   flags:             u64,
   #[serde(skip_serializing_if = "Option::is_none")]
   message_reference: Option<Reference>,
   #[serde(skip_serializing_if = "Option::is_none")]
   allowed_mentions:  Option<Mentions>,
   attachments:       Vec<Upload>,
}

impl Draft {
   #[must_use]
   pub fn new(content: &str) -> Self {
      Self {
         content:           content.to_owned(),
         flags:             0,
         message_reference: None,
         allowed_mentions:  None,
         attachments:       Vec::new(),
      }
   }

   /// As a reply to `message` that pings its author, the client's default.
   #[must_use]
   pub fn replying_to(mut self, message: u64) -> Self {
      self.message_reference = Some(Reference {
         message_id: message.to_string(),
      });
      self.allowed_mentions = Some(Mentions { replied_user: true });
      self
   }

   /// With a file named `filename` attached.
   #[must_use]
   pub fn attachment(mut self, filename: &str) -> Self {
      self.attachments.push(Upload {
         filename: filename.to_owned(),
      });
      self
   }
}

/// A message as Discord took it from the gateway, after the plugin saw it.
#[derive(Deserialize)]
pub struct Received {
   content:     String,
   #[serde(default)]
   attachments: Vec<ReceivedFile>,
}

#[derive(Deserialize)]
struct ReceivedFile {
   filename: String,
   #[serde(default)]
   flags:    u64,
}

const IS_SPOILER: u64 = 1 << 3;

impl Received {
   /// The names of its files that are hidden behind a spoiler.
   #[must_use]
   pub fn spoilered(&self) -> Vec<&str> {
      self
         .attachments
         .iter()
         .filter(|file| file.flags & IS_SPOILER != 0)
         .map(|file| file.filename.as_str())
         .collect()
   }

   #[must_use]
   pub fn content(&self) -> &str {
      &self.content
   }
}

/// A [`Draft`] as it went out, after the plugin saw it.
#[derive(Deserialize)]
pub struct Posted {
   content:          String,
   #[serde(default)]
   flags:            u64,
   #[serde(default)]
   allowed_mentions: Mentions,
   #[serde(default)]
   attachments:      Vec<Upload>,
}

impl Posted {
   #[must_use]
   pub fn content(&self) -> &str {
      &self.content
   }

   /// Nobody gets a notification for it, as with `@silent`.
   #[must_use]
   pub const fn silent(&self) -> bool {
      self.flags & SUPPRESS_NOTIFICATIONS != 0
   }

   /// It pings the author of the message it replies to.
   #[must_use]
   pub const fn pings_reply(&self) -> bool {
      self.allowed_mentions.replied_user
   }

   /// The names its files go out under.
   #[must_use]
   pub fn attachments(&self) -> Vec<&str> {
      self
         .attachments
         .iter()
         .map(|upload| upload.filename.as_str())
         .collect()
   }
}

#[derive(Serialize)]
struct Embed {
   url: String,
}

#[derive(Serialize)]
struct File {
   id:           String,
   filename:     String,
   url:          String,
   content_type: &'static str,
}

#[derive(Serialize)]
struct Author {
   id:       String,
   username: String,
   bot:      bool,
}

/// A message as Discord's API and gateway spell one.
#[derive(Serialize)]
pub struct Message {
   id:         String,
   channel_id: String,
   author:     Author,
   content:    String,
   #[serde(skip_serializing_if = "Option::is_none")]
   guild_id:   Option<String>,
   #[serde(skip_serializing_if = "Option::is_none")]
   nonce:      Option<String>,
   flags:      u64,
   embeds:     Vec<Embed>,
   #[serde(rename = "attachments")]
   files:      Vec<File>,
}

impl Message {
   /// Message `id` from someone else, in channel 1.
   #[must_use]
   pub fn new(id: u64) -> Self {
      Self {
         id:         id.to_string(),
         channel_id: "1".to_owned(),
         author:     Author {
            id:       (ACCOUNT + 1).to_string(),
            username: "someone".to_owned(),
            bot:      false,
         },
         content:    String::new(),
         guild_id:   None,
         nonce:      None,
         flags:      0,
         embeds:     Vec::new(),
         files:      Vec::new(),
      }
   }

   #[must_use]
   pub fn by(mut self, user: u64) -> Self {
      self.author.id = user.to_string();
      self
   }

   #[must_use]
   pub fn in_server(mut self, server: Server) -> Self {
      self.guild_id = Some(server.0.to_string());
      self
   }

   #[must_use]
   pub fn in_channel(mut self, channel: u64) -> Self {
      self.channel_id = channel.to_string();
      self
   }

   #[must_use]
   pub fn saying(mut self, content: &str) -> Self {
      content.clone_into(&mut self.content);
      self
   }

   /// With a file named `filename` attached.
   #[must_use]
   pub fn file(mut self, filename: &str) -> Self {
      let id = self.files.len() + 1;
      let url = format!(
         "https://cdn.discordapp.com/attachments/{}/{id}/{filename}",
         self.id
      );
      let content_type = match filename.rsplit('.').next() {
         Some("png") => "image/png",
         Some("jpg" | "jpeg") => "image/jpeg",
         Some("gif") => "image/gif",
         Some("mp4") => "video/mp4",
         _ => "application/octet-stream",
      };
      self.files.push(File {
         id: id.to_string(),
         filename: filename.to_owned(),
         url,
         content_type,
      });
      self
   }

   /// With a link's preview under it.
   #[must_use]
   pub fn embed(mut self) -> Self {
      self.embeds.push(Embed {
         url: "https://example.com/".to_owned(),
      });
      self
   }

   /// With its embeds hidden, which also drops them from the message.
   #[must_use]
   pub fn suppressed(mut self) -> Self {
      self.flags |= SUPPRESS_EMBEDS;
      self.embeds.clear();
      self
   }

   /// The snowflake the sending client made up, which dates the send.
   #[must_use]
   pub fn nonce(mut self, nonce: u64) -> Self {
      self.nonce = Some(nonce.to_string());
      self
   }

   fn json(&self) -> String {
      serde_json::to_string(self).expect("a message's fields are strings and a bool")
   }
}

/// The plugin under test, started and on.
pub struct App {
   session: Session,
   host:    Host,
}

impl App {
   /// The client the plugin runs in.
   #[must_use]
   pub const fn host(&self) -> Host {
      self.host
   }

   /// The signed-in user.
   #[must_use]
   pub const fn me(&self) -> u64 {
      ACCOUNT
   }

   /// Answers the plugin's `request` to Discord with `status` from here on.
   /// Without an answer a request fails as it does offline.
   pub fn reply(&self, request: Api, status: u16) {
      RECORDER.reply(request, status);
   }

   /// The row the plugin added to the message menu.
   ///
   /// # Panics
   ///
   /// When the plugin added none.
   #[must_use]
   pub fn action(&self) -> Action<'_> {
      let (id, label) = RECORDER.action(MenuTarget::Message).unwrap_or_else(|| {
         panic!(
            "no message menu row as {}, the plugin called:\n{}",
            self.host,
            self.session.trace().join("\n")
         )
      });
      Action {
         app: self,
         id,
         label,
      }
   }

   /// The button the plugin mounted in `slot`.
   ///
   /// # Panics
   ///
   /// When the plugin mounted none there.
   #[must_use]
   pub fn button(&self, slot: MountSlot) -> Button<'_> {
      let (id, label) = RECORDER.button(slot).unwrap_or_else(|| {
         panic!(
            "no button in {slot:?} as {}, the plugin called:\n{}",
            self.host,
            self.session.trace().join("\n")
         )
      });
      Button {
         app: self,
         id,
         label,
      }
   }

   /// A new server the account is in, with no channels.
   #[must_use]
   pub fn server(&self) -> Server {
      Server(RECORDER.discord(Discord::add_server))
   }

   /// Someone else on Discord.
   #[must_use]
   pub fn user(&self) -> User {
      User(RECORDER.discord(Discord::add_user))
   }

   /// Whether others see what the account plays, as its settings have it.
   #[must_use]
   pub fn shows_game_activity(&self) -> bool {
      RECORDER.discord(|discord| discord.shows_game())
   }

   /// A new DM.
   #[must_use]
   pub fn dm(&self) -> Channel {
      Channel(RECORDER.discord(|discord| discord.add_channel(None)))
   }

   /// What the account's message `text` goes out as once the plugin has
   /// seen it, or `None` when the plugin drops it.
   #[must_use]
   pub fn send(&self, text: &str) -> Option<String> {
      let open = RECORDER.discord(|discord| discord.open().map(|channel| channel.to_string()));
      phoenix_runtime::wasm_on_send(text.to_owned(), open.as_deref())
   }

   /// Sends `draft` the way the client does, the text past the plugin's send
   /// hook and then the request past its request hook. `None` when the
   /// plugin drops either.
   ///
   /// # Panics
   ///
   /// When the plugin leaves a body that is no message.
   #[must_use]
   pub fn post(&self, mut draft: Draft) -> Option<Posted> {
      draft.content = self.send(&draft.content)?;
      let body = serde_json::to_vec(&draft).expect("a draft is JSON");
      let body = self.outgoing("messages", body)?;
      Some(serde_json::from_slice(&body).expect("the plugin leaves a message"))
   }

   /// The body of the client's own `POST` to `endpoint` of the open channel
   /// as the plugin left it, or `None` when the plugin kept it from Discord.
   fn outgoing(&self, endpoint: &str, body: Vec<u8>) -> Option<Vec<u8>> {
      let channel = RECORDER.discord(|discord| discord.open()).unwrap_or(1);
      let url = format!("https://discord.com/api/v9/channels/{channel}/{endpoint}");
      self.observed(&url, body)
   }

   fn observed(&self, url: &str, body: Vec<u8>) -> Option<Vec<u8>> {
      let action = discord::observe_request("POST", url, &[], &body).now_or_pass();
      self.session.wait().expect("the plugin settles");
      match action {
         RequestAction::Pass => Some(body),
         RequestAction::Replace(body) => Some(body),
         RequestAction::Drop | RequestAction::Respond { .. } => None,
      }
   }

   /// Whether `report`, which the client sends by itself, reaches Discord.
   #[must_use]
   pub fn reports(&self, report: Routine) -> bool {
      let sent = match report {
         Routine::Typing => self.outgoing("typing", Vec::new()),
         Routine::Analytics => self.observed("https://discord.com/api/v9/science", b"{}".to_vec()),
         Routine::Metrics => self.observed("https://discord.com/api/v9/metrics/v2", b"{}".to_vec()),
      };
      sent.is_some()
   }

   /// Uploads `files` the way the client does before it posts their
   /// message, and returns the names they go up under.
   ///
   /// # Panics
   ///
   /// When the plugin keeps the upload from Discord or leaves no file list.
   #[must_use]
   pub fn upload(&self, files: &[&str]) -> Vec<String> {
      #[derive(Serialize, Deserialize)]
      struct Uploads {
         files: Vec<Upload>,
      }

      let uploads = Uploads {
         files: files
            .iter()
            .map(|filename| {
               Upload {
                  filename: (*filename).to_owned(),
               }
            })
            .collect(),
      };
      let body = serde_json::to_vec(&uploads).expect("an upload is JSON");
      let body = self
         .outgoing("attachments", body)
         .expect("the upload is sent");
      serde_json::from_slice::<Uploads>(&body)
         .expect("the plugin leaves a file list")
         .files
         .into_iter()
         .map(|upload| upload.filename)
         .collect()
   }

   /// Waits for the plugin to finish, pickers it shows on the way included.
   fn settle(&self) {
      // A picker is answered on a thread of its own, which the runtime does
      // not count as the plugin running.
      let picking = RECORDER.picks_waiting();
      let mut waited = Duration::ZERO;
      while RECORDER.picks_waiting() && waited < PICKER {
         thread::sleep(POLL);
         waited += POLL;
      }
      if picking {
         thread::sleep(ANSWER);
      }
      self.session.wait().expect("the plugin settles");
   }

   /// Has every site whose URL starts with `url` answer the plugin's HTTP
   /// requests with `status` and `body` as JSON from here on. Without an
   /// answer a request fails as it does offline.
   ///
   /// # Panics
   ///
   /// When `body` is not JSON.
   pub fn web(&self, url: &str, status: u16, body: &impl Serialize) {
      let body = serde_json::to_vec(body).expect("the answer is JSON");
      RECORDER.web(url, status, body);
   }

   /// Runs the plugin's slash command `name` with `typed` after it, and
   /// returns what it leaves to do. A reply is toasted.
   ///
   /// # Panics
   ///
   /// When the plugin has no such command.
   #[must_use]
   pub fn command(&self, name: &str, typed: &str) -> CommandOutcome {
      let open = RECORDER.discord(|discord| discord.open());
      let outcome = commands::run(name, Input::Typed(typed), open)
         .unwrap_or_else(|| panic!("the plugin has no /{name}"));
      self.settle();
      outcome
   }

   /// The tweaks to Discord the plugin holds on, by name. The runtime takes
   /// a settings page's tweaks in no set order.
   #[must_use]
   pub fn tweaks(&self) -> Vec<Tweak> {
      let mut tweaks = RECORDER.tweaks();
      tweaks.sort_by_key(|tweak| format!("{tweak:?}"));
      tweaks
   }

   /// The parts of Discord the plugin keeps hidden, by the client's name
   /// for each, oldest first.
   #[must_use]
   pub fn hidden(&self) -> Vec<String> {
      RECORDER.hidden()
   }

   /// The themes and fonts the plugin has on, oldest first.
   #[must_use]
   pub fn looks(&self) -> Vec<Look> {
      RECORDER.looks()
   }

   /// The page the plugin has open.
   ///
   /// # Panics
   ///
   /// When the plugin has none open.
   #[must_use]
   pub fn page(&self) -> Page<'_> {
      let (id, spec) = RECORDER.page().unwrap_or_else(|| {
         panic!(
            "no page open as {}, the plugin called:\n{}",
            self.host,
            self.session.trace().join("\n")
         )
      });
      Page {
         app: self,
         id,
         spec,
      }
   }

   /// Lets `time` pass, for a plugin that sleeps, and waits for what it
   /// then does. A sleeping plugin does not count as running.
   ///
   /// # Panics
   ///
   /// When the plugin is still running ten seconds later.
   pub fn elapse(&self, time: Duration) {
      thread::sleep(time);
      self.session.wait().expect("the plugin settles");
   }

   /// What a double tap on `message` starts, `None` when the plugin leaves
   /// it to Discord.
   #[must_use]
   pub fn double_tap(&self, message: &Message) -> Option<Gesture> {
      phoenix_runtime::wasm_double_tap(&message.json(), None)
   }

   /// Has the user take option `option` of the next picker the plugin
   /// shows. A picker with no answer waiting is dismissed.
   pub fn pick(&self, option: u32) {
      RECORDER.pick(option);
   }

   /// The links the plugin opened in the browser.
   #[must_use]
   pub fn opened(&self) -> Vec<String> {
      RECORDER.opened()
   }

   /// What the plugin put on the clipboard, oldest first.
   #[must_use]
   pub fn copied(&self) -> Vec<String> {
      RECORDER.copied()
   }

   /// The plugin's setting `key`, as its settings page changes it.
   #[must_use]
   pub const fn setting(&self, key: &'static str) -> Setting<'_> {
      Setting { app: self, key }
   }

   /// Stars a GIF, so it is one of the account's favorites.
   pub fn favorite_gif(&self, url: &str) {
      RECORDER.discord(|discord| discord.favorite(url));
   }

   /// Delivers gateway event `event` with `message`.
   ///
   /// # Panics
   ///
   /// When the Discord build has no such event.
   pub fn gateway(&self, event: Event, message: &Message) {
      let frame = format!(r#"{{"t":{:?},"d":{}}}"#, event.name(), message.json());
      assert!(
         self.session.receive(&frame).expect("the plugin settles"),
         "the Discord build has no {}",
         event.name()
      );
   }

   /// Delivers `change` from the gateway.
   ///
   /// # Panics
   ///
   /// When the Discord build has no event for it.
   pub fn change(&self, change: Change) {
      assert!(
         self
            .session
            .receive(&change.frame())
            .expect("the plugin settles"),
         "the Discord build has no event for {change:?}"
      );
   }

   /// The panel the plugin draws above the account's own, when it draws one.
   #[must_use]
   pub fn panel(&self) -> Option<Panel> {
      RECORDER.panel().map(|panel| {
         Panel {
            title:    panel.title,
            subtitle: panel.subtitle,
         }
      })
   }

   /// Delivers `event` with `message` and returns the message Discord then
   /// took, as the plugin left it. `None` when the plugin kept it from
   /// Discord.
   ///
   /// # Panics
   ///
   /// When the plugin leaves a payload that is no message.
   #[must_use]
   pub fn receive(&self, event: Event, message: &Message) -> Option<Received> {
      let frame = format!(r#"{{"t":{:?},"d":{}}}"#, event.name(), message.json());
      // An earlier event's payload is still there when the plugin drops this
      // one.
      drop(self.session.taken());
      self.session.receive(&frame).expect("the plugin settles");
      let taken = self.session.taken()?;
      Some(serde_json::from_str(&taken).expect("the plugin leaves a message"))
   }

   /// What the plugin draws at `spot` for the thing with `id`, by priority,
   /// once it has finished what drawing it started.
   ///
   /// # Panics
   ///
   /// When the plugin is still running ten seconds later.
   #[must_use]
   pub fn decorations(&self, spot: Decoration, id: u64) -> Vec<Rendered> {
      // The first draw can start work that ends in a redraw.
      drop(phoenix_runtime::wasm_decorate(spot, id));
      self.session.wait().expect("the plugin settles");
      phoenix_runtime::wasm_decorate(spot, id)
   }

   /// The requests the plugin sent to Discord's API, in order.
   #[must_use]
   pub fn requests(&self) -> Vec<Api> {
      RECORDER.requests()
   }

   /// The toasts the plugin showed, in order.
   #[must_use]
   pub fn toasts(&self) -> Vec<String> {
      RECORDER.toasts()
   }
}

/// A server the account is in.
#[derive(Clone, Copy)]
pub struct Server(u64);

impl Server {
   /// A new text channel in it.
   #[must_use]
   pub fn channel(self) -> Channel {
      Channel(RECORDER.discord(|discord| discord.add_channel(Some(self.0))))
   }

   /// `user` as a member of it, joining them first.
   pub fn member(self, user: User) -> Member {
      RECORDER.discord(|discord| discord.join(self.0, user.0));
      Member {
         server: self.0,
         user:   user.0,
      }
   }

   #[must_use]
   pub fn muted(self) -> Self {
      RECORDER.discord(|discord| discord.mute_server(self.0));
      self
   }

   /// Whether its icon shows the unread dot.
   #[must_use]
   pub fn unread(self) -> bool {
      RECORDER.discord(|discord| discord.server_unread(self.0))
   }

   /// The number on its icon's badge.
   #[must_use]
   pub fn mentions(self) -> u32 {
      RECORDER.discord(|discord| discord.server_mentions(self.0))
   }
}

/// Someone else on Discord.
#[derive(Clone, Copy)]
pub struct User(u64);

impl User {
   #[must_use]
   pub const fn id(self) -> u64 {
      self.0
   }

   /// Makes them a friend of the account who is online.
   pub fn befriend(self) {
      RECORDER.discord(|discord| discord.befriend(self.0));
   }
}

/// A user in a server.
#[derive(Clone, Copy)]
pub struct Member {
   server: u64,
   user:   u64,
}

impl Member {
   pub fn nickname(self, nick: &str) {
      RECORDER.discord(|discord| discord.nick(self.server, self.user, nick));
   }

   /// Times them out until `until`, like `2099-01-01T00:00:00.000000+00:00`.
   pub fn time_out_until(self, until: &str) {
      RECORDER.discord(|discord| discord.time_out(self.server, self.user, until));
   }
}

/// A channel or DM the account can read.
#[derive(Clone, Copy)]
pub struct Channel(u64);

impl Channel {
   #[must_use]
   pub fn muted(self) -> Self {
      RECORDER.discord(|discord| discord.mute_channel(self.0));
      self
   }

   /// Puts it on screen, where a press takes place.
   #[must_use]
   pub fn open(self) -> Self {
      RECORDER.discord(|discord| discord.open_channel(self.0));
      self
   }

   #[must_use]
   pub const fn id(self) -> u64 {
      self.0
   }

   /// Someone posts a message in it.
   pub fn message(self) {
      RECORDER.discord(|discord| discord.post(self.0, 0));
   }

   /// Someone posts a message in it that mentions the account.
   pub fn ping(self) {
      RECORDER.discord(|discord| discord.post(self.0, 1));
   }

   #[must_use]
   pub fn unread(self) -> bool {
      RECORDER.discord(|discord| discord.channel_unread(self.0))
   }
}

/// A page a plugin opened, as it was drawn when [`App::page`] read it.
pub struct Page<'app> {
   app:  &'app App,
   id:   u64,
   spec: PageSpec,
}

impl Page<'_> {
   #[must_use]
   pub fn title(&self) -> &str {
      &self.spec.title
   }

   fn nodes(&self) -> Vec<&PageNode> {
      let mut found = Vec::new();
      let mut rest = vec![&self.spec.root];
      while let Some(node) = rest.pop() {
         found.push(node);
         rest.extend(node.children.iter().rev());
      }
      found
   }

   /// Its texts, top to bottom.
   #[must_use]
   pub fn texts(&self) -> Vec<&str> {
      self
         .nodes()
         .into_iter()
         .filter_map(|node| {
            match &node.kind {
               PageKind::Text { text, .. } => Some(text.as_str()),
               _ => None,
            }
         })
         .collect()
   }

   fn buttons_with_keys(&self) -> Vec<(u32, &str)> {
      self
         .nodes()
         .into_iter()
         .filter_map(|node| {
            match &node.kind {
               PageKind::Button { label, .. } => Some((node.key, label.as_str())),
               _ => None,
            }
         })
         .collect()
   }

   /// The labels of its buttons, top to bottom.
   #[must_use]
   pub fn buttons(&self) -> Vec<&str> {
      self
         .buttons_with_keys()
         .into_iter()
         .map(|(_, label)| label)
         .collect()
   }

   /// Types `text` into its text box `input`, counted from 0 from the top.
   ///
   /// # Panics
   ///
   /// When it has no such box, or the plugin is still running ten seconds
   /// later.
   pub fn type_text(&self, input: usize, text: &str) {
      let keys = self
         .nodes()
         .into_iter()
         .filter(|node| matches!(node.kind, PageKind::Input { .. }))
         .map(|node| node.key)
         .collect::<Vec<u32>>();
      phoenix_runtime::wasm_page_event(self.id, PageEvent::Typed(keys[input], text.to_owned()));
      self.app.settle();
   }

   /// Presses its button `button`, counted from 0 as [`Page::buttons`]
   /// lists them.
   ///
   /// # Panics
   ///
   /// When it has no such button, or the plugin is still running ten
   /// seconds later.
   pub fn press(&self, button: usize) {
      let (key, _) = self.buttons_with_keys()[button];
      phoenix_runtime::wasm_page_event(self.id, PageEvent::Pressed(key));
      self.app.settle();
   }
}

/// One of a plugin's settings.
pub struct Setting<'app> {
   app: &'app App,
   key: &'static str,
}

impl Setting<'_> {
   fn choose(&self, value: Chosen) {
      phoenix_runtime::set_setting(self.app.session.name(), self.key, value);
      self.app.settle();
   }

   /// Types `value` into it.
   ///
   /// # Panics
   ///
   /// When the plugin is still running ten seconds later.
   pub fn text(&self, value: &str) {
      self.choose(Chosen::Text(value.to_owned()));
   }

   /// Picks the choice whose value is `value` from its list.
   ///
   /// # Panics
   ///
   /// When the plugin is still running ten seconds later.
   pub fn pick(&self, value: &str) {
      self.choose(Chosen::Text(value.to_owned()));
   }

   /// Sets its number to `value`.
   ///
   /// # Panics
   ///
   /// When the plugin is still running ten seconds later.
   pub fn number(&self, value: f64) {
      self.choose(Chosen::Number(value));
   }

   /// Flips its switch.
   ///
   /// # Panics
   ///
   /// When the plugin is still running ten seconds later.
   pub fn switch(&self, on: bool) {
      self.choose(Chosen::Switch(on));
   }
}

/// A button a plugin mounted.
pub struct Button<'app> {
   app:   &'app App,
   id:    u64,
   label: String,
}

impl Button<'_> {
   #[must_use]
   pub fn label(&self) -> &str {
      &self.label
   }

   /// Presses the button and waits for the plugin to finish with it.
   ///
   /// # Panics
   ///
   /// When the plugin is still running ten seconds later.
   pub fn press(&self) {
      phoenix_runtime::wasm_button_pressed(self.id);
      self.app.session.wait().expect("the plugin settles");
   }
}

/// A row a plugin added to the message menu.
pub struct Action<'app> {
   app:   &'app App,
   id:    u64,
   label: String,
}

impl Action<'_> {
   #[must_use]
   pub fn label(&self) -> &str {
      &self.label
   }

   /// Whether the row shows in the menu of `message`.
   ///
   /// # Panics
   ///
   /// When the plugin could not be asked.
   #[must_use]
   pub fn shown_on(&self, message: &Message) -> bool {
      phoenix_runtime::wasm_action_asked(self.id, &message.json())
         .expect("the plugin answers whether its row shows")
   }

   /// Presses the row in the menu of `message` and waits for the plugin to
   /// finish with it.
   ///
   /// # Panics
   ///
   /// When the plugin is still running ten seconds later.
   pub fn press(&self, message: &Message) {
      phoenix_runtime::wasm_action_press(self.id, None, &message.json());
      self.app.settle();
   }

   /// Presses row `row` of the row's submenu, counted from 0.
   ///
   /// # Panics
   ///
   /// When the plugin is still running ten seconds later.
   pub fn press_row(&self, row: u32, message: &Message) {
      phoenix_runtime::wasm_action_press(self.id, Some(row), &message.json());
      self.app.settle();
   }
}

/// Runs the body of [`scenario!`](crate::scenario) `test`, whose module is
/// named after its plugin.
///
/// The runtime starts once per process, so the test's own process only
/// starts one child per client `SUNBIRD_EVENTS` has a Discord build for,
/// each running this test alone, and the child starts the plugin and runs
/// `body`. A client the plugin's manifest leaves out is skipped.
///
/// # Panics
///
/// When `body` fails as some client, with what that child printed, or when
/// there is no client to run as.
pub fn run(test: &str, body: impl FnOnce(&App)) {
   // Without the test binary's own crate name, as the test harness spells it.
   let test = test.split_once("::").map_or(test, |(_, rest)| rest);
   let plugin = test
      .rsplit("::")
      .nth(1)
      .unwrap_or_default()
      .replace('_', "-");

   if let Some(host) = env::var(AS).ok().and_then(|host| host.parse::<Host>().ok()) {
      let paths = Paths::from_env(host).unwrap_or_else(|err| panic!("{err}"));
      let session = Session::start(&paths, host, &plugin).unwrap_or_else(|err| panic!("{err}"));
      match session.state().unwrap_or_else(|err| panic!("{err}")) {
         PluginState::Unsupported { .. } => {},
         PluginState::On => body(&App { session, host }),
         state => panic!("{plugin} did not start as {host}: {state:?}"),
      }
      return;
   }

   let this = env::current_exe().expect("the test binary has a path");
   let hosts = Paths::hosts().unwrap_or_else(|err| panic!("{err}"));
   assert!(!hosts.is_empty(), "SUNBIRD_EVENTS has no <host>.events");
   let failures = thread::scope(|scope| {
      hosts
         .into_iter()
         .map(|host| {
            let mut child = Command::new(&this);
            child
               .args([test, "--exact", "--nocapture", "--test-threads=1"])
               .env(AS, host.to_string());
            (host, scope.spawn(move || child.output()))
         })
         .collect::<Vec<_>>()
         .into_iter()
         .filter_map(|(host, child)| {
            let ran = child.join().ok()?.expect("the test binary starts");
            (!ran.status.success()).then(|| {
               format!(
                  "as {host}:\n{}",
                  String::from_utf8_lossy(&ran.stderr).trim_end()
               )
            })
         })
         .collect::<Vec<String>>()
   });
   assert!(failures.is_empty(), "{}", failures.join("\n"));
}
