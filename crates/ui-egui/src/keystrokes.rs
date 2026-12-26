//! Hands the keys of a slow frame over in steps, so that fast typing loses none.
//!
//! A slow frame brings several keystrokes at once, but egui and most widgets look at a frame as a
//! whole: a one-line field drops what follows Enter, and Tab is found only after the field has
//! read every letter of the frame. So a frame may hold only keys that belong together: the
//! letters before Enter, Tab, Escape or a shortcut, then that key, then what follows it. The rest
//! waits here, in order, for the next frames. A frame with a single keystroke passes unchanged.
//!
//! Use: keep one [`Keystrokes`] in the app and call [`Keystrokes::hand_over`] first in
//! `raw_input_hook`. Written for the egui 0.37 forks of the suite; it needs nothing but egui.
use egui::{Event, Id, ImeEvent, Key, ViewportId};
use std::collections::VecDeque;

/// Completed frames without a key that later keys wait for a text field to take the keyboard: a
/// field that Enter, Tab or Ctrl+F opens is often drawn, and focused, only one or two frames later.
const FRAMES_TO_OPEN: u8 = 2;

/// What takes the keys in the coming frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// A text field, or an editor of the app's own that has the keyboard now.
    Field,
    /// No text field that egui knows: shortcuts, buttons, lists.
    Keys,
    /// Something where a single letter opens an editor (the cells of a sheet): each letter alone.
    Cells,
    /// A cell opened by typing: letters stay in it, but the first arrow key closes it.
    Entry,
}

impl Place {
    /// [`Place::Field`] while an egui text field has the keyboard, else [`Place::Keys`]. An app
    /// that types on its own canvas says [`Place::Field`] itself while it does.
    pub fn of(ctx: &egui::Context) -> Self {
        if ctx.text_edit_focused() { Self::Field } else { Self::Keys }
    }
}

/// Input waiting for its frame.
#[derive(Default)]
pub struct Keystrokes {
    waiting: VecDeque<Event>,
    /// What was handed over last, and after how many passes. While no further pass has run (a
    /// hidden window), that input is still untaken and nothing may be added to it.
    handed: Option<(u64, Vec<Event>)>,
    /// Whether the last keystroke may open or move a text field.
    opening: Opening,
    /// Frames without a keystroke since then.
    idle: u8,
    /// What had the keyboard when the last frame began.
    focused: Option<Id>,
    /// A key waits for a new field to be drawn once. Never twice in a row.
    settling: bool,
    /// The waiting keys arrived together with the last one handed over.
    burst: bool,
}

/// Whether a keystroke may give the keyboard to another text field.
#[derive(Clone, Copy, Default, PartialEq)]
enum Opening {
    #[default]
    No,
    /// If none has the keyboard in the next frame, one may be about to get it.
    UnlessField,
    /// The field that has the keyboard now may still lose it to another: Ctrl+F, Escape, F2.
    Always,
}

/// An event that can change what takes the next one.
#[derive(Clone, Copy, PartialEq)]
enum Step<'a> {
    /// Typed text, or text of an input method.
    Letter(&'a str),
    /// A key that acts instead of typing.
    Act(Key),
    /// A key with Ctrl or Cmd.
    Chord(Key),
    Clipboard,
    Click,
}

impl Step<'_> {
    fn opening(self) -> Opening {
        match self {
            // On a canvas the space bar may open a search.
            Self::Letter(" ") => Opening::UnlessField,
            Self::Act(Key::Backspace | Key::Delete) | Self::Letter(_) | Self::Clipboard => Opening::No,
            Self::Act(key) if moves(key) => Opening::No,
            Self::Act(Key::Enter | Key::Tab | Key::Insert) | Self::Click => Opening::UnlessField,
            // Selecting, copying, undoing and marking keep the text that is open.
            Self::Chord(Key::A | Key::B | Key::C | Key::I | Key::U | Key::V | Key::X | Key::Y | Key::Z) => Opening::No,
            Self::Chord(key) if moves(key) || matches!(key, Key::Backspace | Key::Delete) => Opening::No,
            Self::Act(_) | Self::Chord(_) => Opening::Always,
        }
    }
}

/// The step `event` is, if it is one. Every other event belongs to a step beside it.
fn step(event: &Event) -> Option<Step<'_>> {
    let types = |text: &str| text.chars().any(|c| !c.is_control());
    match event {
        Event::Text(text) | Event::Ime(ImeEvent::Commit(text) | ImeEvent::Preedit { text, .. }) => types(text).then_some(Step::Letter(text)),
        // Such as deleting the text around the cursor, which goes with the commit after it.
        Event::Ime(_) => Some(Step::Letter("")),
        // Ctrl and Alt together are AltGr, which types.
        Event::Key { key, pressed: true, modifiers: m, .. } if (m.ctrl || m.command) && !m.alt => Some(Step::Chord(*key)),
        Event::Key { key, pressed: true, .. } if acts(*key) => Some(Step::Act(*key)),
        Event::Copy | Event::Cut | Event::Paste(_) | Event::PasteImage(_) => Some(Step::Clipboard),
        Event::PointerButton { pressed: true, .. } => Some(Step::Click),
        _ => None,
    }
}

/// Keys that type no character. (Space does: it stays with its text.)
fn acts(key: Key) -> bool {
    use Key::{Backspace, Delete, Enter, Escape, F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, Insert, Tab};
    moves(key) || matches!(key, Enter | Tab | Escape | Backspace | Delete | Insert | F1 | F2 | F3 | F4 | F5 | F6 | F7 | F8 | F9 | F10 | F11 | F12)
}

fn moves(key: Key) -> bool {
    matches!(
        key,
        Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight | Key::Home | Key::End | Key::PageUp | Key::PageDown
    )
}

fn is_press(event: &Event) -> bool {
    matches!(event, Event::Key { pressed: true, .. })
}

/// Whether the step at `next` may come in the same frame as the one at `last`.
fn together(events: &[Event], last: usize, next: usize, place: Place) -> bool {
    let (Some(a), Some(b)) = (step(&events[last]), step(&events[next])) else { return true };
    let between = &events[last + 1..next];
    // egui marks repeats later, so a held key is known by its missing release. Its repeats share
    // a frame, or they would run on after the key is let go.
    let held = !between.iter().any(|e| matches!(e, Event::Key { pressed: false, .. }));
    match (a, b) {
        (Step::Letter(a), Step::Letter(b)) => {
            let alone = place == Place::Cells || (place == Place::Keys && a == " ");
            !alone || (a == b && held && between.iter().any(is_press))
        }
        (Step::Act(a), Step::Act(b)) => a == b && held && !(place == Place::Entry && moves(a)),
        (Step::Chord(a), Step::Chord(b)) => a == b && held,
        // A key right before the text of an input method was pressed in the input method.
        (Step::Act(_), Step::Letter(_)) => between.is_empty() && matches!(events[next], Event::Ime(ImeEvent::Commit(_))),
        // Ctrl+C arrives as a key and as a copy, Shift+Delete as a key and as a cut.
        (Step::Chord(_) | Step::Act(Key::Delete | Key::Insert), Step::Clipboard) | (Step::Click, Step::Click) => true,
        _ => false,
    }
}

/// Where the keystroke of the step at `at` begins, not before `from`: with the change of the
/// modifiers and the key press that belong to it. A browser's canvas sends a letter's text before
/// its key, every other source after it.
fn begin(events: &[Event], from: usize, at: usize) -> usize {
    let names = |event: &Event, key: Key| match event {
        Event::Text(text) => text.eq_ignore_ascii_case(key.symbol_or_name()) || (key == Key::Space && text == " "),
        _ => false,
    };
    let mut start = at;
    if let (Event::Text(_), Some(Event::Key { key, pressed: true, .. })) = (&events[at], at.checked_sub(1).map(|i| &events[i]))
        && at > from
        && step(&events[at - 1]).is_none()
    {
        let before = at.checked_sub(2).map(|i| &events[i]);
        let of_the_text_before = before.is_some_and(|e| matches!(e, Event::Text(_)) && (names(e, *key) || !names(&events[at], *key)));
        if !of_the_text_before {
            start -= 1;
        }
    }
    while start > from && matches!(events[start - 1], Event::ModifiersChanged(_)) {
        start -= 1;
    }
    start
}

/// How many of `events` go into this frame, and the place of the last step among them.
fn first_frame(events: &[Event], place: Place) -> (usize, Option<usize>) {
    let mut last: Option<usize> = None;
    for (at, event) in events.iter().enumerate() {
        match (last, step(event)) {
            (Some(l), Some(_)) if !together(events, l, at, place) => return (begin(events, l + 1, at), last),
            (_, Some(_)) => last = Some(at),
            // Letting Shift go right after Shift+Tab must not make it Tab.
            (Some(l), None) if matches!(event, Event::ModifiersChanged(_)) && !matches!(step(&events[l]), Some(Step::Letter(_))) => {
                return (at, last);
            }
            _ => {}
        }
    }
    (events.len(), last)
}

impl Keystrokes {
    /// Leaves in `raw` what the coming frame may take and keeps the rest for the next ones.
    /// `place` is what takes the keys now, usually [`Place::of`].
    pub fn hand_over(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput, place: Place) {
        // Another window's input is not in this order.
        if raw.viewport_id != ViewportId::ROOT {
            return;
        }
        let focused = ctx.memory(|m| m.focused());
        let new_field = place != Place::Keys && focused.is_some() && focused != self.focused;
        self.focused = focused;
        if self.split(&mut raw.events, place, new_field, ctx.cumulative_pass_nr()) {
            ctx.request_repaint();
        }
    }

    /// [`Self::hand_over`] after `pass` completed passes. `new_field`: a field got the keyboard in the
    /// last pass. egui lets it keep Tab, Escape and the arrows only once it was drawn with the
    /// keyboard; before that they would move the focus to another widget. Returns whether a frame is needed for more.
    fn split(&mut self, events: &mut Vec<Event>, place: Place, new_field: bool, pass: u64) -> bool {
        if let Some((at, handed)) = &self.handed
            && *at == pass
        {
            // The window is hidden and has not taken the last input. The host gives it
            // back in front of the new events; one that keeps it is right here too.
            let given_back = if events.starts_with(handed) { handed.len() } else { 0 };
            self.waiting.extend(events.drain(given_back..));
            return false;
        }
        self.waiting.extend(events.drain(..));
        let waiting = self.waiting.make_contiguous();
        let (mut count, mut last) = first_frame(waiting, place);
        let opening = match self.opening {
            Opening::No => false,
            Opening::UnlessField => place == Place::Keys,
            Opening::Always => true,
        };
        let first = waiting.iter().position(|e| step(e).is_some());
        self.settling = new_field && !self.settling && matches!(first.and_then(|at| step(&waiting[at])), Some(Step::Act(_)));
        if let Some(first) = first
            && (self.settling
                || (opening && self.idle < FRAMES_TO_OPEN && (self.burst || matches!(step(&waiting[first]), Some(Step::Letter(_))))))
        {
            (count, last) = (begin(waiting, 0, first), None);
        }
        match last.and_then(|at| step(&waiting[at])) {
            Some(step) => (self.opening, self.idle) = (step.opening(), 0),
            None => self.idle = self.idle.saturating_add(1),
        }
        events.extend(self.waiting.drain(..count));
        self.burst = !self.waiting.is_empty();
        self.handed = (!events.is_empty()).then(|| (pass, events.clone()));
        self.burst
    }
}

#[cfg(test)]
#[path = "keystrokes_tests.rs"]
mod tests;
