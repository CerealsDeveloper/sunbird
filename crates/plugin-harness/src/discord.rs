//! The servers and channels the signed-in account sees, answering
//! libdiscord's read state commands the way Discord 0.1.0.2498 does.
//!
//! `list_unread_channels` leaves out a muted channel and every channel of a
//! muted server, pinged or not, while `list_guilds` still counts their
//! mentions and `ack_guilds` clears them.

use serde::{
   Deserialize,
   Serialize,
};

#[derive(Default)]
struct Channel {
   unread:   bool,
   muted:    bool,
   mentions: u32,
}

struct Server {
   name:     String,
   muted:    bool,
   channels: Vec<u64>,
}

/// Ids count up from here, clear of the ones tests make up.
const FIRST: u64 = 1_000_000;

#[derive(Default)]
pub struct Discord {
   servers:  Vec<(u64, Server)>,
   channels: Vec<(u64, Channel)>,
}

#[derive(Serialize)]
struct Guild<'discord> {
   id:       String,
   name:     &'discord str,
   unread:   bool,
   mentions: u32,
}

#[derive(Serialize)]
struct Unread {
   channel_id: String,
   guild_id:   Option<String>,
   mentions:   u32,
}

#[derive(Serialize)]
struct MuteState {
   muted:   bool,
   expired: bool,
}

#[derive(Serialize)]
struct MuteSettings {
   state: MuteState,
}

/// The requests this Discord plays, as libdiscord spells them.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Command {
   ListGuilds,
   ListUnreadChannels,
   GuildMuteSettings { guild_id: String },
   AckGuilds { guild_ids: Vec<String> },
}

impl Discord {
   const fn next(&self) -> u64 {
      FIRST + (self.servers.len() + self.channels.len()) as u64
   }

   pub fn add_server(&mut self) -> u64 {
      let id = self.next();
      self.servers.push((id, Server {
         name:     format!("server {}", self.servers.len() + 1),
         muted:    false,
         channels: Vec::new(),
      }));
      id
   }

   /// A channel of `server`, or a DM without one.
   pub fn add_channel(&mut self, server: Option<u64>) -> u64 {
      let id = self.next();
      self.channels.push((id, Channel::default()));
      if let Some(server) = server.and_then(|server| self.server(server)) {
         server.channels.push(id);
      }
      id
   }

   fn server(&mut self, id: u64) -> Option<&mut Server> {
      self
         .servers
         .iter_mut()
         .find(|(known, _)| *known == id)
         .map(|(_, server)| server)
   }

   fn channel(&self, id: u64) -> Option<&Channel> {
      self
         .channels
         .iter()
         .find(|(known, _)| *known == id)
         .map(|(_, channel)| channel)
   }

   fn channel_mut(&mut self, id: u64) -> Option<&mut Channel> {
      self
         .channels
         .iter_mut()
         .find(|(known, _)| *known == id)
         .map(|(_, channel)| channel)
   }

   pub fn mute_server(&mut self, id: u64) {
      if let Some(server) = self.server(id) {
         server.muted = true;
      }
   }

   pub fn mute_channel(&mut self, id: u64) {
      if let Some(channel) = self.channel_mut(id) {
         channel.muted = true;
      }
   }

   /// A new message in channel `id` that mentions the account `mentions`
   /// times.
   pub fn post(&mut self, id: u64, mentions: u32) {
      if let Some(channel) = self.channel_mut(id) {
         channel.unread = true;
         channel.mentions += mentions;
      }
   }

   pub fn channel_unread(&self, id: u64) -> bool {
      self.channel(id).is_some_and(|channel| channel.unread)
   }

   fn of<'discord>(
      &'discord self,
      server: &'discord Server,
   ) -> impl Iterator<Item = &'discord Channel> {
      server.channels.iter().filter_map(|id| self.channel(*id))
   }

   /// Whether the server shows as unread, which no muted channel makes it.
   pub fn server_unread(&self, id: u64) -> bool {
      self.servers.iter().any(|(known, server)| {
         *known == id
            && !server.muted
            && self
               .of(server)
               .any(|channel| channel.unread && !channel.muted)
      })
   }

   /// The number on the server's badge.
   pub fn server_mentions(&self, id: u64) -> u32 {
      self
         .servers
         .iter()
         .filter(|(known, _)| *known == id)
         .flat_map(|(_, server)| self.of(server))
         .map(|channel| channel.mentions)
         .sum()
   }

   fn unread(&self) -> Vec<Unread> {
      self
         .channels
         .iter()
         .filter(|(_, channel)| channel.unread && !channel.muted)
         .filter_map(|(id, channel)| {
            let server = self
               .servers
               .iter()
               .find(|(_, server)| server.channels.contains(id));
            if server.is_some_and(|(_, server)| server.muted) {
               return None;
            }
            Some(Unread {
               channel_id: id.to_string(),
               guild_id:   server.map(|(id, _)| id.to_string()),
               mentions:   channel.mentions,
            })
         })
         .collect()
   }

   fn ack(&mut self, servers: &[String]) {
      let channels = self
         .servers
         .iter()
         .filter(|(id, _)| servers.contains(&id.to_string()))
         .flat_map(|(_, server)| server.channels.clone())
         .collect::<Vec<u64>>();
      for id in channels {
         if let Some(channel) = self.channel_mut(id) {
            channel.unread = false;
            channel.mentions = 0;
         }
      }
   }

   /// The `ok` value of `request`, or `None` for one this Discord does not
   /// play.
   pub fn command(&mut self, request: &str) -> Option<String> {
      let reply = match serde_json::from_str::<Command>(request).ok()? {
         Command::ListGuilds => {
            let guilds = self
               .servers
               .iter()
               .map(|(id, server)| {
                  Guild {
                     id:       id.to_string(),
                     name:     &server.name,
                     unread:   self.server_unread(*id),
                     mentions: self.server_mentions(*id),
                  }
               })
               .collect::<Vec<Guild<'_>>>();
            serde_json::to_string(&guilds)
         },
         Command::ListUnreadChannels => serde_json::to_string(&self.unread()),
         Command::GuildMuteSettings { guild_id } => {
            let muted = self
               .servers
               .iter()
               .any(|(id, server)| id.to_string() == guild_id && server.muted);
            serde_json::to_string(&MuteSettings {
               state: MuteState {
                  muted,
                  expired: false,
               },
            })
         },
         Command::AckGuilds { guild_ids } => {
            self.ack(&guild_ids);
            return Some("null".to_owned());
         },
      };
      reply.ok()
   }
}
