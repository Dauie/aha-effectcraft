//! Hands the input of a slow frame over in order, giving typed text its own frame.
//!
//! A one-line field drops what follows Enter, and Tab is found only after the field has read the
//! whole frame's text. Keep text and the editing keys around it in separate steps. Before typing
//! starts and after a click ends it, commands and pointer events still share their original frame.
//! Whatever follows a split waits in the same queue, including pointer releases.
//!
//! Use: keep one [`Keystrokes`] in the app and call [`Keystrokes::hand_over`] first in
//! `raw_input_hook`. Written for the egui 0.37 forks of the suite; it needs nothing but egui.
use egui::{Event, Id, ImeEvent, Key, RawInput, ViewportId};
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
    ///
    /// A field that is gone still counts for one frame, unless the app takes the focus from it in the frame it closes.
    pub fn of(ctx: &egui::Context) -> Self {
        if ctx.text_edit_focused() { Self::Field } else { Self::Keys }
    }
}

/// Input waiting for its frame.
#[derive(Default)]
pub struct Keystrokes {
    waiting: VecDeque<Event>,
    /// For each of them, the character its key types on the Latin layout
    /// ([`RawInput::latin_layout_chars`]): shortcuts read it in the frame of the key.
    latin: VecDeque<Option<char>>,
    /// The last handoff, even when empty, and its pass number. A hidden window can call the hook
    /// again without a pass running; keep new input queued without advancing pacing again.
    handed: Option<(u64, Vec<Event>)>,
    /// The latest step's possible focus transition; absent after two idle frames.
    pacing: Option<Pacing>,
    /// A click or real idle passes end a typing burst, but the queue's own waits do not.
    typing: bool,
    /// A click or Tab may open a field. Keep a queued leading space with its text even if
    /// no field takes focus before the bounded wait expires.
    field_may_open: bool,
    /// What had the keyboard when the last frame began.
    focused: Option<Id>,
    /// The last key handed over, while it is held down.
    held: Option<Key>,
}

/// Only timing hints, separate from the event queue, hidden-window replay and physical key state.
#[derive(Clone, Copy)]
struct Pacing {
    opening: Opening,
    /// egui may still report the editor that just closed until it has drawn another frame.
    left_field: bool,
    idle: u8,
    /// The latest step delivered text, which may have just opened a field.
    last_text: bool,
    /// The latest action followed real text and may be handing its editor's focus onward.
    text_handoff: bool,
}

/// Whether a keystroke may give the keyboard to another text field, weakest to strongest.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Opening {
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

/// A text payload, not a modifier, release, or clipboard command without data. Space is also a
/// canvas command; on its own it must not wait for another command's possible editor.
fn text_payload(event: &Event) -> bool {
    match event {
        Event::Paste(_) | Event::PasteImage(_) => true,
        _ => matches!(step(event), Some(Step::Letter(text)) if text != " "),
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
    let click = step(&events[at]) == Some(Step::Click);
    while start > from && (matches!(events[start - 1], Event::ModifiersChanged(_)) || (click && matches!(events[start - 1], Event::PointerMoved(_)))) {
        start -= 1;
    }
    start
}

/// How much of `events` this frame can take. Before typing (and from a click on), keep the
/// original non-text run intact; during typing keep the editing steps separate.
fn first_frame(events: &[Event], place: Place, mut typing: bool, mut field_may_open: bool) -> usize {
    let mut last: Option<usize> = None;
    let mut leading_space = false;
    for (at, event) in events.iter().enumerate() {
        let Some(next) = step(event) else {
            // Within typing, letting Shift go right after Shift+Tab must not make it Tab.
            if typing && matches!(event, Event::ModifiersChanged(_)) && last.is_some_and(|l| !matches!(step(&events[l]), Some(Step::Letter(_) | Step::Click))) {
                return at;
            }
            continue;
        };
        // In Fields, Entry and Cells, a space is text. On the canvas it can open a search,
        // unless a pending focus change will take this leading space and the letters after it.
        let space = next == Step::Letter(" ");
        if space && place == Place::Keys && field_may_open && last.is_none_or(|l| step(&events[l]) != Some(Step::Letter(" "))) {
            leading_space = events[at + 1..]
                .iter()
                .find(|event| step(event).is_some_and(|s| s != Step::Letter(" ")))
                .is_some_and(text_payload);
        }
        // In the ordinary handoff a paste payload may belong to the preceding Ctrl+V or Shift+Insert.
        let paste_key = next == Step::Chord(Key::V)
            || matches!(event, Event::Key { key: Key::Insert, pressed: true, modifiers, .. } if modifiers.shift);
        let attached_paste = paste_key
            && events[at + 1..].iter().find(|event| step(event).is_some()).is_some_and(|event| matches!(event, Event::Paste(_) | Event::PasteImage(_)));
        let text = text_payload(event) || (space && (place != Place::Keys || leading_space)) || attached_paste;
        if let Some(l) = last {
            let text_place = if leading_space { Place::Field } else { place };
            let boundary = if typing { next == Step::Click || !together(events, l, at, text_place) } else { text };
            if boundary {
                return begin(events, l + 1, at);
            }
        }
        last = Some(at);
        if matches!(next, Step::Click | Step::Act(Key::Tab)) {
            field_may_open = true;
        }
        typing = next != Step::Click && (typing || text);
    }
    events.len()
}

/// Whether the step at `at` is `held`, a key that is still down, once more.
fn repeats(events: &[Event], at: usize, held: Option<Key>) -> bool {
    let Some(held) = held else { return false };
    let is_held = |event: Option<&Event>| matches!(event, Some(Event::Key { key, pressed: true, .. }) if *key == held);
    let released = events[..at].iter().any(|e| matches!(e, Event::Key { key, pressed: false, .. } if *key == held));
    let is_letter = matches!(step(&events[at]), Some(Step::Letter(_)));
    !released && (is_held(events.get(at)) || (is_letter && (is_held(events.get(at + 1)) || is_held(at.checked_sub(1).and_then(|i| events.get(i))))))
}

impl Keystrokes {
    /// Leaves in `raw` what the coming frame may take and keeps the rest for the next ones.
    /// `place` is what takes the keys now, usually [`Place::of`]. An app that takes a key out of the
    /// events because of another one in the same frame does it before this call.
    pub fn hand_over(&mut self, ctx: &egui::Context, raw: &mut RawInput, place: Place) {
        // Another window's input is not in this order.
        if raw.viewport_id != ViewportId::ROOT {
            return;
        }
        let focused = ctx.memory(|m| m.focused());
        let new_field = place != Place::Keys && focused.is_some() && focused != self.focused;
        self.focused = focused;
        // A hidden window has no frames. Once it is shown, this runs again before its first one.
        let hidden = raw.viewports.get(&raw.viewport_id).and_then(egui::ViewportInfo::visible) == Some(false);
        if self.split(raw, place, new_field, ctx.cumulative_pass_nr()) && !hidden {
            ctx.request_repaint();
        }
    }

    /// [`Self::hand_over`] after `pass` completed passes. `new_field`: a field got the keyboard in the
    /// last pass. egui lets it keep Tab, Escape and the arrows only once it was drawn with the
    /// keyboard; before that they would move the focus to another widget. Returns whether a frame is needed for more.
    fn split(&mut self, raw: &mut RawInput, place: Place, new_field: bool, pass: u64) -> bool {
        if let Some((at, handed)) = &self.handed
            && *at == pass
        {
            // The window is hidden and has not taken the last input. The host gives it
            // back in front of the new events; one that keeps it is right here too.
            let given_back = if raw.events.starts_with(handed) { handed.len() } else { 0 };
            self.take(raw, given_back);
            return !self.waiting.is_empty();
        }
        self.take(raw, 0);
        let waiting = self.waiting.make_contiguous();
        let pacing = self.pacing;
        let mut count = first_frame(waiting, place, self.typing, self.field_may_open);
        if let Some(pacing) = pacing
            && let Some(first) = waiting.iter().position(|e| step(e).is_some())
            && let Some(next) = step(&waiting[first])
            && !repeats(waiting, first, self.held)
        {
            let opening = match pacing.opening {
                Opening::No => false,
                Opening::UnlessField => place == Place::Keys,
                Opening::Always => true,
            } || (pacing.left_field && place == Place::Field && !new_field && pacing.idle == 0);
            // A paste can come attached to a chord (Ctrl+V); inspect everything belonging to
            // this step, not just the key that announced it. A lone Space is not a backlog.
            let text = waiting[first..count].iter().any(text_payload)
                || (next == Step::Letter(" ") && waiting[count..].iter().any(text_payload));
            let settling = new_field && pacing.last_text && pacing.idle == 0 && matches!(next, Step::Act(_));
            if settling || (opening && (text || pacing.text_handoff)) {
                count = begin(waiting, 0, first);
            }
        }
        let delivered = &waiting[..count];
        // A release can open an editor after the press's own wait expired. It contributes
        // to the focus handoff without becoming a split point.
        let released = !matches!(place, Place::Field | Place::Entry)
            && delivered.iter().any(|event| matches!(event, Event::PointerButton { button: egui::PointerButton::Primary, pressed: false, .. }));
        let mut steps = delivered.iter().filter_map(step).chain(released.then_some(Step::Click)).peekable();
        if steps.peek().is_some() {
            let (mut opening, mut left_field, mut clicked, mut field_may_open) = (Opening::No, false, false, false);
            for step in steps {
                opening = opening.max(step.opening());
                left_field |= match step {
                    Step::Act(Key::Enter | Key::Tab) | Step::Click => matches!(place, Place::Field | Place::Entry),
                    Step::Act(key) => place == Place::Entry && moves(key),
                    _ => false,
                };
                clicked |= step == Step::Click;
                field_may_open |= matches!(step, Step::Click | Step::Act(Key::Tab));
            }
            let delivered_text = delivered.iter().any(|event| text_payload(event) || (place != Place::Keys && step(event) == Some(Step::Letter(" "))));
            self.pacing = Some(Pacing {
                opening,
                left_field,
                idle: 0,
                last_text: delivered_text,
                text_handoff: !clicked && !delivered_text && pacing.is_some_and(|p| p.last_text),
            });
            self.typing = delivered_text || (!clicked && self.typing);
            self.field_may_open = field_may_open;
        } else {
            if let Some(pacing) = &mut self.pacing {
                pacing.idle += 1;
                if pacing.idle == FRAMES_TO_OPEN {
                    self.pacing = None;
                }
            }
            if self.pacing.is_none() && count == waiting.len() {
                self.typing = false;
                self.field_may_open = false;
            }
        }
        for (event, latin) in self.waiting.drain(..count).zip(self.latin.drain(..count)) {
            if let Event::Key { key, physical_key, pressed, .. } = &event {
                if *pressed {
                    self.held = Some(*key);
                } else if self.held == Some(*key) {
                    self.held = None;
                }
                raw.latin_layout_chars.extend(physical_key.zip(latin).filter(|_| *pressed));
            } else if event == Event::WindowFocused(false) {
                // Its release goes to another window.
                self.held = None;
            }
            raw.events.push(event);
        }
        self.handed = Some((pass, raw.events.clone()));
        !self.waiting.is_empty()
    }

    /// Moves the events of `raw` from `start` on to the waiting ones, each with its Latin character.
    fn take(&mut self, raw: &mut RawInput, start: usize) {
        let characters = &raw.latin_layout_chars;
        // The newest one: those of the input given back come first.
        let latin = |event: &Event| match event {
            Event::Key { physical_key: Some(physical), pressed: true, .. } => characters.iter().rfind(|(key, _)| key == physical).map(|(_, c)| *c),
            _ => None,
        };
        for event in raw.events.drain(start..) {
            let missing = self.missing_releases(&event);
            self.latin.push_back(latin(&event));
            self.waiting.push_back(event);
            for release in missing {
                self.latin.push_back(None);
                self.waiting.push_back(release);
            }
        }
        if start == 0 {
            raw.latin_layout_chars.clear();
        }
    }

    /// When `event` lets Cmd or Ctrl go: the releases of the keys pressed with it that still wait.
    /// Browsers on a Mac send none for them, and eframe adds one only for a key egui has seen.
    fn missing_releases(&self, event: &Event) -> Vec<Event> {
        let Event::ModifiersChanged(now) = event else { return Vec::new() };
        if now.ctrl || now.command || now.mac_cmd {
            return Vec::new();
        }
        let mut down: Vec<(Key, Option<Key>)> = Vec::new();
        for event in &self.waiting {
            if let Event::Key { key, physical_key, pressed, modifiers: m, .. } = event {
                down.retain(|(k, _)| k != key);
                if *pressed && (m.ctrl || m.command || m.mac_cmd) {
                    down.push((*key, *physical_key));
                }
            }
        }
        let release = |(key, physical_key)| Event::Key { key, physical_key, pressed: false, repeat: false, modifiers: *now };
        down.into_iter().map(release).collect()
    }

    /// A browser's clipboard callback must deliver its event in this frame. Keep the queued prefix
    /// in front of the new input, without using the normal focus/typing pacing for this frame.
    pub fn hand_over_clipboard(&mut self, ctx: &egui::Context, raw: &mut RawInput) {
        if raw.viewport_id != ViewportId::ROOT {
            return;
        }
        let pass = ctx.cumulative_pass_nr();
        let given_back = self.handed.as_ref().filter(|(at, handed)| *at == pass && raw.events.starts_with(handed)).map_or(0, |(_, handed)| handed.len());
        self.take(raw, given_back);
        for (event, latin) in self.waiting.drain(..).zip(self.latin.drain(..)) {
            if let Event::Key { key, physical_key, pressed, .. } = &event {
                if *pressed {
                    self.held = Some(*key);
                } else if self.held == Some(*key) {
                    self.held = None;
                }
                raw.latin_layout_chars.extend(physical_key.zip(latin).filter(|_| *pressed));
            } else if event == Event::WindowFocused(false) {
                self.held = None;
            }
            raw.events.push(event);
        }
        self.focused = ctx.memory(|m| m.focused());
        self.pacing = None;
        self.typing = false;
        self.field_may_open = false;
        self.handed = Some((pass, raw.events.clone()));
    }
}

#[cfg(test)]
#[path = "keystrokes_tests.rs"]
mod tests;
