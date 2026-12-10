//! The wasm half of `floating-panel-demo`: one floating panel built from
//! nodes instead of page sections.
//!
//! The tracks, the dropdown, the segmented control, the bar, the radio group
//! and the checkbox are Discord's own components, which the node vocabulary
//! gained with `ui.open-dialog`, so a panel draws them without a section kind
//! of its own. A build whose locators miss one leaves that row out. The
//! window's two thumbs are the one track the host draws itself, so it is
//! there whatever the build has. A panel also reports only `dismissed` to a
//! wasm plugin, so where it was dragged to is not remembered the way the
//! TypeScript demo remembers it.

use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   settings::{
      Kind,
      Spec,
      SwitchSpec,
      Value,
      define,
      get,
   },
   types::Icon,
   ui::{
      Align,
      Badge,
      Button,
      ButtonStyle,
      Checkbox,
      Component,
      FloatingPanel,
      Input,
      InputStyle,
      Mounted,
      Node,
      PanelHeight,
      PanelWidth,
      Progress,
      Range,
      Scroll,
      Select,
      SelectEntry,
      Slider,
      SliderMark,
      Space,
      Stack,
      Text,
      TextStyle,
      Toggle,
      TrackAccent,
      mount,
      open_floating_panel,
      set_floating_panel,
   },
};
use sunbird_sdk::Slot;

/// Every node a press can land on. The derive numbers them from zero, and
/// nodes that take no press carry [`PLAIN`] instead.
#[derive(Clone, Copy, sunbird_sdk::Tag)]
enum Hook {
   /// The composer button that opens and closes the panel.
   Open,
   /// The panel's root, which hears `dismissed` when its cross is pressed.
   Panel,
   /// Discord's own slider, which reports where it was dragged to.
   Volume,
   Zoom,
   /// The button in the panel's own header, beside collapse and close.
   HeaderAdd,
   /// Discord's dropdown, segmented control, radio group and checkbox.
   Accent,
   Span,
   Alerts,
   Tagged,
   /// The two-thumb range, which reports both ends at once.
   Window,
   Apply,
   Reset,
   AddRow,
   Highlight,
   Note,
}

/// A tag no handler converts, for the nodes that only show something.
const PLAIN: u32 = 1000;

/// The settings page, which a `#[derive(Settings)]` struct cannot describe
/// because it has a button on it.
fn define_settings() {
   define(&[
      Spec {
         key:         "open".to_owned(),
         title:       "Floating panel".to_owned(),
         description: Some("Opens or closes the demo panel.".to_owned()),
         kind:        Kind::Button(None),
      },
      Spec {
         key:         "dragAnywhere".to_owned(),
         title:       "Drag from anywhere".to_owned(),
         description: Some("Move it by any part of it, not only its title bar.".to_owned()),
         kind:        Kind::Switch(SwitchSpec {
            default: false,
            holds:   None,
         }),
      },
      Spec {
         key:         "minimizable".to_owned(),
         title:       "Collapse control".to_owned(),
         description: Some("Draw the dash in its header that collapses it.".to_owned()),
         kind:        Kind::Switch(SwitchSpec {
            default: true,
            holds:   None,
         }),
      },
      Spec {
         key:         "closable".to_owned(),
         title:       "Close control".to_owned(),
         description: Some("Draw the cross in its header.".to_owned()),
         kind:        Kind::Switch(SwitchSpec {
            default: true,
            holds:   None,
         }),
      },
      Spec {
         key:         "fitWidth".to_owned(),
         title:       "Fit to content".to_owned(),
         description: Some(
            "Widen it to its widest row instead of keeping the host's width.".to_owned(),
         ),
         kind:        Kind::Switch(SwitchSpec {
            default: false,
            holds:   None,
         }),
      },
      Spec {
         key:         "fitHeight".to_owned(),
         title:       "Never scroll".to_owned(),
         description: Some("Drop the body's height cap, so it grows with every row.".to_owned()),
         kind:        Kind::Switch(SwitchSpec {
            default: false,
            holds:   None,
         }),
      },
   ]);
}

/// A switch's value, or `default` before it has ever been touched.
fn switch(key: &str, default: bool) -> bool {
   match get(key) {
      Value::Switch(on) => on,
      _ => default,
   }
}

fn look() -> FloatingPanel {
   FloatingPanel {
      title:         "Floating panel demo (wasm)".to_owned(),
      at:            None,
      minimized:     false,
      drag_anywhere: switch("dragAnywhere", false),
      minimizable:   switch("minimizable", true),
      closable:      switch("closable", true),
      max_height:    if switch("fitHeight", false) {
         PanelHeight::Fit
      } else {
         PanelHeight::Fixed(420.0)
      },
      width:         if switch("fitWidth", false) {
         PanelWidth::Fit
      } else {
         PanelWidth::Standard
      },
      // Fitted, it may grow to its widest row but never past this, and it
      // keeps a readable width when its rows are short.
      min_width:     Some(260.0),
      max_width:     Some(720.0),
   }
}

/// Applies the settings to the open panel. `set_floating_panel` changes it
/// where it stands, so nothing has to be closed and rebuilt.
fn apply_look() {
   PANEL.with_borrow(|panel| {
      if let Some(panel) = panel {
         let _ = set_floating_panel(&panel.mounted, &look());
      }
   });
}

fn toggle_panel() {
   if PANEL.with_borrow(Option::is_some) {
      PANEL.set(None);
   } else if let Err(err) = open() {
      sunbird::plugin::ui::toast(&format!("floating panel: {err}"));
   }
}

const WINDOW_STEP: f32 = 5.0;

/// What the dropdown, the segmented control and the radio group offer, each
/// as a value and the label shown for it.
const ACCENTS: [(&str, &str); 3] = [("blurple", "Blurple"), ("green", "Green"), ("red", "Red")];
const SPANS: [(&str, &str); 3] = [("day", "Day"), ("week", "Week"), ("month", "Month")];
const ALERTS: [(&str, &str); 3] = [
   ("all", "All messages"),
   ("mentions", "Only @mentions"),
   ("none", "Nothing"),
];

struct State {
   volume:    f32,
   zoom:      f32,
   low:       f32,
   high:      f32,
   accent:    String,
   span:      String,
   alerts:    String,
   tagged:    bool,
   rows:      u32,
   highlight: bool,
   applied:   String,
   note:      String,
}

impl Default for State {
   fn default() -> Self {
      Self {
         volume:    40.0,
         zoom:      100.0,
         low:       20.0,
         high:      70.0,
         accent:    ACCENTS[0].0.to_owned(),
         span:      SPANS[1].0.to_owned(),
         alerts:    ALERTS[1].0.to_owned(),
         tagged:    true,
         rows:      1,
         highlight: true,
         applied:   "nothing yet".to_owned(),
         note:      String::new(),
      }
   }
}

/// The panel while it is open. Dropping `mounted` closes it, and the nodes
/// are kept so a press can update them in place instead of rebuilding.
struct Panel {
   mounted:   Mounted,
   highlight: Node,
   volume:    Node,
   zoom:      Node,
   window:    Node,
   /// The two-thumb track, absent on a build the host cannot draw it on.
   track:     Option<Node>,
   applied:   Node,
   rows:      Node,
   /// The line naming what the dropdown picked.
   picked:    Node,
   /// The bar the segmented control fills, where this build has one.
   bar:       Option<Node>,
   /// The checkbox's row and the badge it shows in it.
   tagged:    (Node, Option<Node>),
   /// The count in the panel's header, fed a new number from outside the
   /// header itself: whatever changes the rows updates this.
   count:     Option<Node>,
}

thread_local! {
   static OPENER: RefCell<Option<(Node, Mounted)>> = const { RefCell::new(None) };
   static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
   static STATE: RefCell<State> = RefCell::new(State::default());
}

fn stack(gap: Space, align: Align) -> Stack {
   Stack {
      gap,
      align,
      // A row that outgrows the card wraps instead of running off its right
      // edge, where nothing on it could be pressed.
      wrap: true,
   }
}

fn ui(err: sunbird::plugin::ui::UiError) -> String {
   err.name().to_owned()
}

fn text_node(tag: u32, value: &str, style: TextStyle) -> Result<Node, String> {
   Node::create(tag, &Component::Text(Text {
      value: value.to_owned(),
      style,
      color: None,
   }))
   .map_err(ui)
}

fn button_node(tag: Hook, label: &str, style: ButtonStyle) -> Result<Node, String> {
   Node::create(tag.into(), &Component::Button(Button {
      label:    label.to_owned(),
      icon:     None,
      style,
      active:   false,
      disabled: false,
   }))
   .map_err(ui)
}

/// Discord's own track, which reports where it was dragged to as a decimal.
fn track(value: f32, min: f32, max: f32, step: f32, marks: &[f32]) -> Slider {
   Slider {
      min,
      max,
      step,
      value,
      marks: marks
         .iter()
         .map(|&value| {
            SliderMark {
               value,
               label: Some(format!("{value:.0}%")),
            }
         })
         .collect(),
   }
}

/// A titled column holding the track where this build has one, with the
/// readout under it either way, since Discord's slider shows no value of its
/// own unless a mark labels one.
fn track_row(title: &str, track: Option<&Node>, readout: &Node) -> Result<Node, String> {
   let column =
      Node::create(PLAIN, &Component::Column(stack(Space::Xs, Align::Stretch))).map_err(ui)?;
   column.insert(&text_node(PLAIN, title, TextStyle::Label)?, None);
   if let Some(track) = track {
      column.insert(track, None);
   }
   column.insert(readout, None);
   Ok(column)
}

/// A titled column holding `control`, for a component that carries no label.
fn titled(title: &str, control: &Node) -> Result<Node, String> {
   let column =
      Node::create(PLAIN, &Component::Column(stack(Space::Xs, Align::Stretch))).map_err(ui)?;
   column.insert(&text_node(PLAIN, title, TextStyle::Label)?, None);
   column.insert(control, None);
   Ok(column)
}

/// `entries` as a pick list, with `selected` chosen: one shape for the
/// dropdown, the segmented control and the radio group.
fn pick(entries: &[(&str, &str)], selected: &str) -> Select {
   Select {
      entries:  entries
         .iter()
         .map(|&(value, label)| {
            SelectEntry {
               value: value.to_owned(),
               label: label.to_owned(),
            }
         })
         .collect(),
      selected: Some(selected.to_owned()),
   }
}

/// The label `entries` shows for `value`, or the value where it lists none.
fn label_of(entries: &[(&str, &str)], value: &str) -> String {
   entries
      .iter()
      .find(|entry| entry.0 == value)
      .map_or(value, |entry| entry.1)
      .to_owned()
}

/// How much of a month `span` covers, which the bar reads out.
fn filled(span: &str) -> Progress {
   Progress {
      value: match span {
         "day" => 1.0 / 3.0,
         "week" => 2.0 / 3.0,
         _ => 1.0,
      },
      label: format!("{} covered", label_of(&SPANS, span)),
   }
}

fn volume_text(state: &State) -> String {
   format!("{:.0}%", state.volume)
}

fn zoom_text(state: &State) -> String {
   format!("{:.0}%", state.zoom)
}

fn picked_text(state: &State) -> String {
   format!(
      "{} accent, {} alerts",
      label_of(&ACCENTS, &state.accent),
      label_of(&ALERTS, &state.alerts)
   )
}

fn window_text(state: &State) -> String {
   format!("{:.0}\u{2013}{:.0}", state.low, state.high)
}

/// The window as the host draws it. A drag holds its own value for a moment
/// and then the node's record takes over again, so the node is what has to
/// carry where the thumbs landed.
fn window_range(state: &State) -> Range {
   Range {
      min:    0.0,
      max:    100.0,
      step:   WINDOW_STEP,
      low:    state.low,
      high:   state.high,
      // Discord's own blue, to sit with the hosted slider above it rather
      // than with the theme. `TrackAccent::Theme` is the other half of this.
      accent: TrackAccent::Discord,
   }
}

fn set_text(node: &Node, value: &str, style: TextStyle) {
   let _ = node.update(&Component::Text(Text {
      value: value.to_owned(),
      style,
      color: None,
   }));
}

/// Builds the tree and hands it to the host as a floating panel.
fn open() -> Result<(), String> {
   let state = snapshot();
   let root = Node::create(
      Hook::Panel.into(),
      &Component::Column(stack(Space::Md, Align::Stretch)),
   )
   .map_err(ui)?;
   root.insert(
      &text_node(
         PLAIN,
         "Nodes, not sections: Discord's own controls, in a panel.",
         TextStyle::Muted,
      )?,
      None,
   );
   let volume = text_node(PLAIN, &volume_text(&state), TextStyle::Code)?;
   let track_at = Node::create_slider(
      Hook::Volume.into(),
      &track(state.volume, 0.0, 100.0, 5.0, &[]),
   )
   .ok();
   root.insert(&track_row("Volume", track_at.as_ref(), &volume)?, None);
   let zoom = text_node(PLAIN, &zoom_text(&state), TextStyle::Code)?;
   // Marked, the way Discord marks its own text size slider.
   let marked = Node::create_slider(
      Hook::Zoom.into(),
      &track(state.zoom, 50.0, 200.0, 25.0, &[50.0, 100.0, 150.0, 200.0]),
   )
   .ok();
   root.insert(&track_row("Zoom", marked.as_ref(), &zoom)?, None);
   // Two thumbs on one track, which the host draws out of its own divs
   // rather than from a component of Discord's.
   let window = text_node(PLAIN, &window_text(&state), TextStyle::Code)?;
   let track = Node::create_range(Hook::Window.into(), window_range(&state)).ok();
   root.insert(&track_row("Window", track.as_ref(), &window)?, None);
   // Discord's own dropdown, segmented control, bar, radio group, checkbox
   // and badge. Each is left out of the panel where this build has none.
   if let Ok(accent) = Node::create_select(Hook::Accent.into(), &pick(&ACCENTS, &state.accent)) {
      root.insert(&titled("Accent", &accent)?, None);
   }
   if let Ok(span) = Node::create_segmented(Hook::Span.into(), &pick(&SPANS, &state.span)) {
      root.insert(&titled("Span", &span)?, None);
   }
   let bar = Node::create_progress(Hook::Panel.into(), &filled(&state.span)).ok();
   if let Some(bar) = &bar {
      root.insert(bar, None);
   }
   if let Ok(alerts) = Node::create_radio(Hook::Alerts.into(), &pick(&ALERTS, &state.alerts)) {
      root.insert(&titled("Alerts", &alerts)?, None);
   }
   let tagged_row =
      Node::create(PLAIN, &Component::Row(stack(Space::Sm, Align::Center))).map_err(ui)?;
   if let Ok(check) = Node::create_checkbox(Hook::Tagged.into(), &Checkbox {
      label:   "Tag it as new".to_owned(),
      checked: state.tagged,
   }) {
      tagged_row.insert(&check, None);
   }
   let badge = Node::create_badge(Hook::Panel.into(), &Badge {
      text:  "NEW".to_owned(),
      color: None,
   })
   .ok();
   if let Some(badge) = &badge
      && state.tagged
   {
      tagged_row.insert(badge, None);
   }
   root.insert(&tagged_row, None);
   let picked = text_node(PLAIN, &picked_text(&state), TextStyle::Muted)?;
   root.insert(&picked, None);
   let buttons =
      Node::create(PLAIN, &Component::Row(stack(Space::Sm, Align::Center))).map_err(ui)?;
   buttons.insert(&button_node(Hook::Apply, "Apply", ButtonStyle::Primary)?, None);
   buttons.insert(
      &button_node(Hook::AddRow, "Add a row", ButtonStyle::Secondary)?,
      None,
   );
   buttons.insert(&button_node(Hook::Reset, "Reset", ButtonStyle::Danger)?, None);
   root.insert(&buttons, None);
   let highlight = Node::create(Hook::Highlight.into(), &highlight_switch(state.highlight))
      .map_err(ui)?;
   root.insert(&highlight, None);
   let applied = text_node(PLAIN, &format!("Applied: {}", state.applied), TextStyle::Body)?;
   root.insert(&applied, None);
   root.insert(&Node::create(PLAIN, &Component::Divider).map_err(ui)?, None);
   // A text box, which reports what was typed and what was entered.
   root.insert(
      &Node::create(Hook::Note.into(), &Component::Input(Input {
         initial:     state.note.clone(),
         placeholder: "A note, which this panel echoes".to_owned(),
         style:       InputStyle::Plain,
         multiline:   false,
      }))
      .map_err(ui)?,
      None,
   );
   // The five text styles and the six button styles, beside an icon.
   let styles = Node::create(PLAIN, &Component::Row(stack(Space::Sm, Align::Center))).map_err(ui)?;
   for (value, style) in [
      ("heading", TextStyle::Heading),
      ("label", TextStyle::Label),
      ("body", TextStyle::Body),
      ("muted", TextStyle::Muted),
      ("code", TextStyle::Code),
   ] {
      styles.insert(&text_node(PLAIN, value, style)?, None);
   }
   root.insert(&styles, None);
   let variants =
      Node::create(PLAIN, &Component::Row(stack(Space::Sm, Align::Center))).map_err(ui)?;
   for (label, style) in [
      ("primary", ButtonStyle::Primary),
      ("secondary", ButtonStyle::Secondary),
      ("ghost", ButtonStyle::Ghost),
      ("pill", ButtonStyle::Pill),
      ("danger", ButtonStyle::Danger),
   ] {
      variants.insert(&button_node(Hook::Apply, label, style)?, None);
   }
   variants.insert(
      &Node::create(Hook::Apply.into(), &Component::Button(Button {
         label:    "icon".to_owned(),
         icon:     Some(Icon::Mana("PuzzlePiecePlus".to_owned())),
         style:    ButtonStyle::Icon,
         active:   false,
         disabled: false,
      }))
      .map_err(ui)?,
      None,
   );
   // A button with a label beside its icon, and a bare icon node after it.
   variants.insert(
      &Node::create(Hook::Apply.into(), &Component::Button(Button {
         label:    "labelled".to_owned(),
         icon:     Some(Icon::Mana("MagnifyingGlassPlus".to_owned())),
         style:    ButtonStyle::Secondary,
         active:   false,
         disabled: false,
      }))
      .map_err(ui)?,
      None,
   );
   // Not a button: the icon node on its own, which is why it does nothing
   // when pressed.
   variants.insert(
      &Node::create(PLAIN, &Component::Icon(Icon::Mana("SettingsCircle".to_owned())))
         .map_err(ui)?,
      None,
   );
   root.insert(&variants, None);
   root.insert(&Node::create(PLAIN, &Component::Divider).map_err(ui)?, None);
   // A scroll of its own, so the rows scroll inside the panel's own cap.
   let rows = Node::create(PLAIN, &Component::Scroll(Scroll {
      max_height: Some(120),
      columns:    1,
   }))
   .map_err(ui)?;
   root.insert(&rows, None);
   // The header's own tree, which the panel draws before its collapse and
   // close controls. It is not part of `root`, and its nodes are updated
   // like any others, so the count below changes without the panel being
   // handed anything again.
   let head = Node::create(PLAIN, &Component::Row(stack(Space::Xs, Align::Center))).map_err(ui)?;
   let count = Node::create_badge(Hook::Panel.into(), &row_count(state.rows)).ok();
   if let Some(count) = &count {
      head.insert(count, None);
   }
   head.insert(
      &button_node(Hook::HeaderAdd, "+", ButtonStyle::Secondary)?,
      None,
   );
   let mounted = open_floating_panel(
      &FloatingPanel {
         at: Some((900.0, 120.0)),
         ..look()
      },
      &root,
      Some(&head),
   )
   .map_err(ui)?;
   PANEL.set(Some(Panel {
      mounted,
      highlight,
      volume,
      zoom,
      window,
      track,
      applied,
      rows,
      picked,
      bar,
      tagged: (tagged_row, badge),
      count,
   }));
   refill_rows();
   Ok(())
}

/// Keeps the rows under the body at the counted number, which is how the body
/// is pushed past `max_height` and made to scroll. The header's badge counts
/// the same rows, so it is fed here: a count in a header is only worth having
/// if something other than the header can change it.
fn refill_rows() {
   let count = STATE.with_borrow(|state| state.rows);
   PANEL.with_borrow(|panel| {
      let Some(panel) = panel else {
         return;
      };
      for row in 1..=count {
         if let Ok(node) = text_node(PLAIN, &format!("Row {row} of {count}"), TextStyle::Muted) {
            panel.rows.insert(&node, None);
         }
      }
      if let Some(badge) = &panel.count {
         let _ = badge.update_badge(&row_count(count));
      }
   });
}

/// The header's badge, which counts the rows under the body.
fn row_count(rows: u32) -> Badge {
   Badge {
      text:  rows.to_string(),
      color: None,
   }
}

fn highlight_switch(on: bool) -> Component {
   Component::Toggle(Toggle {
      label: "Highlight the state".to_owned(),
      on,
   })
}

fn snapshot() -> State {
   STATE.with_borrow(|state| State {
      applied: state.applied.clone(),
      note: state.note.clone(),
      accent: state.accent.clone(),
      span: state.span.clone(),
      alerts: state.alerts.clone(),
      ..*state
   })
}

fn redraw() {
   let state = snapshot();
   PANEL.with_borrow(|panel| {
      let Some(panel) = panel else {
         return;
      };
      set_text(&panel.volume, &volume_text(&state), TextStyle::Code);
      set_text(&panel.zoom, &zoom_text(&state), TextStyle::Code);
      set_text(&panel.window, &window_text(&state), TextStyle::Code);
      if let Some(track) = &panel.track {
         let _ = track.update_range(window_range(&state));
      }
      set_text(&panel.picked, &picked_text(&state), TextStyle::Muted);
      let note = if state.note.is_empty() {
         String::new()
      } else {
         format!("
Note: {}", state.note)
      };
      set_text(
         &panel.applied,
         &format!("Applied: {}{note}", state.applied),
         if state.highlight { TextStyle::Heading } else { TextStyle::Body },
      );
      // The host draws a toggle from its node, so the node is what has to
      // carry the new value: without this it keeps the one it was created
      // with however often it is pressed.
      let _ = panel.highlight.update(&highlight_switch(state.highlight));
   });
}

struct FloatingPanelDemo;

#[sunbird_sdk::plugin(
   tags: Hook,
   platform: "desktop",
   description: "Example wasm floating panel: node tree, stepped values and a scrolling body",
   version: "0.1.0",
   author: "sunbird",
   enabled: false,
   unlisted: true,
)]
impl Plugin for FloatingPanelDemo {
   async fn init() -> Result<(), String> {
      let node = Node::create(Hook::Open.into(), &Component::Button(Button {
         label:    "Floating panel demo".to_owned(),
         icon:     Some(Icon::Mana("PuzzlePiecePlus".to_owned())),
         style:    ButtonStyle::Icon,
         active:   false,
         disabled: false,
      }))
      .map_err(ui)?;
      let mounted = mount(Slot::ComposerActions.name(), &node).map_err(ui)?;
      OPENER.set(Some((node, mounted)));
      define_settings();
      Ok(())
   }

   async fn setting_pressed(key: String) {
      if key == "open" {
         toggle_panel();
      }
   }

   async fn setting_changed(_key: String, _value: Value) {
      apply_look();
   }

   async fn ui_event(tag: Hook, event: Event, _place: sunbird::plugin::types::Place) {
      match (tag, event) {
         (Hook::Open, Event::Press) => toggle_panel(),
         // The host reports this when the panel's own cross closed it.
         (Hook::Panel, Event::Dismissed) => PANEL.set(None),
         (Hook::Apply, Event::Press) => {
            STATE.with_borrow_mut(|state| {
               state.applied = format!(
                  "volume {:.0}, zoom {:.0}, window {:.0}-{:.0}, {} accent",
                  state.volume,
                  state.zoom,
                  state.low,
                  state.high,
                  label_of(&ACCENTS, &state.accent)
               );
            });
            redraw();
         },
         // Both of these count the same rows, and the header's badge hears
         // about it either way.
         (Hook::AddRow | Hook::HeaderAdd, Event::Press) => {
            STATE.with_borrow_mut(|state| state.rows += 1);
            refill_rows();
         },
         (Hook::Reset, Event::Press) => {
            STATE.set(State::default());
            // The rows already on screen stay, so the panel is rebuilt.
            if PANEL.with_borrow(Option::is_some) {
               PANEL.set(None);
               let _ = open();
            }
         },
         // A track reports where it was dragged to as a decimal, and the
         // dropdown, the segmented control and the radio group report the
         // value of the entry picked.
         (Hook::Volume | Hook::Zoom, Event::Input(value)) => {
            if let Ok(at) = value.parse::<f32>() {
               STATE.with_borrow_mut(|state| {
                  if matches!(tag, Hook::Volume) {
                     state.volume = at;
                  } else {
                     state.zoom = at;
                  }
               });
               redraw();
            }
         },
         // Both ends at once, as `low,high`, whichever thumb was dragged.
         (Hook::Window, Event::Input(pair)) => {
            if let Some((low, high)) = pair.split_once(',')
               && let (Ok(low), Ok(high)) = (low.parse::<f32>(), high.parse::<f32>())
            {
               STATE.with_borrow_mut(|state| {
                  state.low = low;
                  state.high = high;
               });
               redraw();
            }
         },
         (Hook::Accent, Event::Input(value)) => {
            STATE.with_borrow_mut(|state| state.accent = value);
            redraw();
         },
         (Hook::Alerts, Event::Input(value)) => {
            STATE.with_borrow_mut(|state| state.alerts = value);
            redraw();
         },
         (Hook::Span, Event::Input(value)) => {
            STATE.with_borrow_mut(|state| state.span = value);
            let span = STATE.with_borrow(|state| state.span.clone());
            PANEL.with_borrow(|panel| {
               if let Some(bar) = panel.as_ref().and_then(|panel| panel.bar.as_ref()) {
                  let _ = bar.update_progress(&filled(&span));
               }
            });
         },
         // The badge is in the row only while the box is ticked, which is
         // what a node tree does instead of redrawing from a spec.
         (Hook::Tagged, Event::Toggled(on)) => {
            STATE.with_borrow_mut(|state| state.tagged = on);
            PANEL.with_borrow(|panel| {
               if let Some((row, Some(badge))) = panel.as_ref().map(|panel| &panel.tagged) {
                  if on {
                     row.insert(badge, None);
                  } else {
                     row.remove(badge);
                  }
               }
            });
         },
         (Hook::Highlight, Event::Toggled(on)) => {
            STATE.with_borrow_mut(|state| state.highlight = on);
            redraw();
         },
         // `input` is each keystroke, `submit` the Enter that ended it.
         (Hook::Note, Event::Input(text) | Event::Submit(text)) => {
            STATE.with_borrow_mut(|state| state.note = text);
            redraw();
         },
         _ => {},
      }
   }
}
