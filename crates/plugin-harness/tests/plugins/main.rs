//! Every plugin's own tests, each a module named after its plugin, with `_`
//! for `-`.
//!
//! They need `SUNBIRD_STAND_IN`, `SUNBIRD_EVENTS` and `SUNBIRD_PLUGINS`, as
//! [`plugin_harness::Paths::from_env`] reads them, which
//! `scripts/test-plugins.nu` sets up.

mod anonymise_file_names;
mod block_keywords;
mod call_timer;
mod clear_urls;
mod emoji_spam;
mod fix_embeds;
mod game_activity_toggle;
mod gif_names;
mod gif_shuffle;
mod message_latency;
mod no_blocked_messages;
mod no_reply_mention;
mod no_telemetry;
mod quick_delete;
mod read_all;
mod reverse_image_search;
mod send_timestamps;
mod server_list_indicators;
mod show_timeout_duration;
mod silent_message_toggle;
mod silent_typing;
mod spoiler_mode;
mod taptap;
mod text_replace;
mod translate;
mod unsuppress_embeds;
mod view_raw;
