//! Every test of a form also runs without the repair and must go wrong there.
use super::*;
use egui::{Context, Id, Modifiers, RawInput, TextEdit};

fn key(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }
}

fn press(k: Key) -> Vec<Event> {
    vec![key(k, true, Modifiers::NONE), key(k, false, Modifiers::NONE)]
}

fn shifted(k: Key) -> Vec<Event> {
    let mut events = vec![Event::ModifiersChanged(Modifiers::SHIFT), key(k, true, Modifiers::SHIFT), key(k, false, Modifiers::SHIFT)];
    events.push(Event::ModifiersChanged(Modifiers::NONE));
    events
}

fn text(t: &str) -> Event {
    Event::Text(t.into())
}

fn commit(t: &str) -> Event {
    Event::Ime(ImeEvent::Commit(t.into()))
}

fn preedit(t: &str) -> Event {
    Event::Ime(ImeEvent::Preedit { text: t.into(), active_range_chars: None })
}

/// The events of typing `keys`: `\n` is Enter, `\t` Tab, `^` Shift+Tab, `<` Backspace. A browser's canvas sends a
/// letter's text before its key, every other source after it.
fn typed(keys: &str, text_first: bool) -> Vec<Vec<Event>> {
    let stroke = |c: char| match c {
        '\n' => press(Key::Enter),
        '\t' => press(Key::Tab),
        '^' => shifted(Key::Tab),
        '<' => press(Key::Backspace),
        _ => {
            let k = if c == ' ' { Key::Space } else { Key::from_name(&c.to_string()).expect("a key") };
            let mut events = press(k);
            events.insert(usize::from(!text_first), text(&c.to_string()));
            events
        }
    };
    keys.chars().map(stroke).collect()
}

fn split(keys: &mut Keystrokes, events: &mut Vec<Event>, place: Place, new_field: bool, pass: u64) -> bool {
    let mut raw = RawInput { events: std::mem::take(events), ..Default::default() };
    let more = keys.split(&mut raw, place, new_field, pass);
    *events = raw.events;
    more
}

/// The frames `events` arrive in, all sent at once.
fn frames(events: &[Event], place: Place) -> Vec<Vec<Event>> {
    let mut keys = Keystrokes::default();
    let (mut raw, mut frames) = (events.to_vec(), Vec::new());
    for pass in 0..200 {
        let more = split(&mut keys, &mut raw, place, false, pass);
        frames.push(std::mem::take(&mut raw));
        if !more {
            break;
        }
    }
    assert_eq!(frames.concat(), events, "nothing is lost and the order stays");
    frames
}

#[test]
fn letters_enter_and_what_follows_have_a_frame_each() {
    for text_first in [false, true] {
        for enter in ["\n", "\t", "^"] {
            let part = |keys: &str| typed(keys, text_first).concat();
            let frames = frames(&part(&format!("12{enter}30")), Place::Field);
            let frames: Vec<_> = frames.into_iter().filter(|f| f.iter().any(|e| step(e).is_some())).collect();
            assert_eq!(frames.len(), 3, "{enter:?}, text first: {text_first}");
            assert_eq!(frames[0], part("12"));
            assert!(frames[2].ends_with(&part("30")));
        }
    }
}

#[test]
fn a_letter_stays_with_its_key() {
    // Rolled over: the second key goes down before the first is let go.
    let (a, b) = (key(Key::A, true, Modifiers::NONE), key(Key::B, true, Modifiers::NONE));
    let canvas = [text("a"), a.clone(), text("b"), b.clone()];
    assert_eq!(frames(&canvas, Place::Cells), [canvas[..2].to_vec(), canvas[2..].to_vec()]);
    let field = [a, text("a"), b, text("b")];
    assert_eq!(frames(&field, Place::Cells), [field[..2].to_vec(), field[2..].to_vec()]);
    let after_enter = [press(Key::Enter), field[..2].to_vec()].concat();
    assert_eq!(frames(&after_enter, Place::Field), [press(Key::Enter), field[..2].to_vec()]);
}

#[test]
fn the_space_bar_may_open_a_search_but_not_in_a_field() {
    let typed = typed(" ab c", true).concat();
    assert_eq!(frames(&typed, Place::Field).len(), 1);
    let steps = |place| frames(&typed, place).iter().filter(|f| f.iter().any(|e| step(e).is_some())).count();
    assert_eq!(steps(Place::Keys), 3, "the space, `ab` with the next one, `c`");
}

/// A checkbox cell takes the key and leaves the text only because it sees both at once.
#[test]
fn the_space_bar_and_its_text_share_a_frame() {
    for modifiers in [Modifiers::NONE, Modifiers::SHIFT] {
        let (down, up) = (key(Key::Space, true, modifiers), key(Key::Space, false, modifiers));
        for space in [[text(" "), down.clone()], [down.clone(), text(" ")]] {
            let text_first = matches!(space[0], Event::Text(_));
            let space = [vec![Event::ModifiersChanged(modifiers)], space.to_vec(), vec![up.clone(), Event::ModifiersChanged(Modifiers::NONE)]].concat();
            // Between letters, after Enter, and pressed twice.
            let around = |keys: &str| typed(keys, text_first).concat();
            let all = [around("a"), space.clone(), around("b\n"), space.clone(), space].concat();
            for place in [Place::Cells, Place::Keys, Place::Entry, Place::Field] {
                let count = |f: &[Event]| {
                    let keys = f.iter().filter(|e| matches!(e, Event::Key { key: Key::Space, pressed: true, .. })).count();
                    (keys, f.iter().filter(|e| **e == text(" ")).count())
                };
                for frame in frames(&all, place) {
                    let (keys, texts) = count(&frame);
                    assert_eq!(keys, texts, "{place:?}, {modifiers:?}, text first: {text_first}, {frame:?}");
                    assert!(place != Place::Cells || keys < 2, "each press alone on a grid");
                }
            }
        }
    }
}

#[test]
fn a_held_key_does_not_run_on() {
    for k in [Key::Backspace, Key::ArrowDown, Key::Tab] {
        assert_eq!(frames(&vec![key(k, true, Modifiers::NONE); 9], Place::Field).len(), 1, "{k:?}");
    }
    let arrows = vec![key(Key::ArrowDown, true, Modifiers::NONE); 3];
    assert_eq!(frames(&arrows, Place::Entry).len(), 3, "the first one closes the cell");
    let held = vec![[text("x"), key(Key::X, true, Modifiers::NONE)]; 9].concat();
    assert_eq!(frames(&held, Place::Cells).len(), 1);
    assert_eq!(frames(&typed("xx", true).concat(), Place::Cells).len(), 2, "pressed twice");
    assert_eq!(frames(&typed("<<", true).concat(), Place::Field).len(), 2, "pressed twice");
}

#[test]
fn a_shortcut_keeps_its_modifiers_and_its_clipboard() {
    let copy = [key(Key::C, true, Modifiers::CTRL), Event::Copy, key(Key::C, false, Modifiers::CTRL), Event::ModifiersChanged(Modifiers::NONE)];
    assert_eq!(frames(&copy, Place::Field), [copy[..3].to_vec(), copy[3..].to_vec()]);
    let cut = [key(Key::Delete, true, Modifiers::SHIFT), Event::Cut];
    assert_eq!(frames(&cut, Place::Keys).len(), 1);
    let paste = [text("a"), Event::Paste("b".into()), key(Key::Enter, true, Modifiers::NONE), Event::Paste("c".into())];
    assert_eq!(frames(&paste, Place::Field).len(), 4);
}

/// A Mac's browser sends no release for the Z of Cmd+Z; without one the next Cmd+Z is a repeat.
#[test]
fn a_waiting_shortcut_is_released_with_its_cmd_key() {
    let cmd = Modifiers { mac_cmd: true, command: true, ..Default::default() };
    let undo = [Event::ModifiersChanged(cmd), key(Key::Z, true, cmd), Event::ModifiersChanged(Modifiers::NONE)];
    let mut keys = Keystrokes::default();
    let mut raw = [vec![text("a")], undo.to_vec()].concat();
    let mut got = Vec::new();
    for pass in 0..4 {
        split(&mut keys, &mut raw, Place::Field, false, pass);
        got.append(&mut raw);
    }
    assert_eq!(got, [vec![text("a")], undo.to_vec(), vec![key(Key::Z, false, Modifiers::NONE)]].concat());
}

#[test]
fn a_waiting_key_keeps_its_latin_character() {
    let press = |key, physical| Event::Key { key, physical_key: Some(physical), pressed: true, repeat: false, modifiers: Modifiers::CTRL };
    let mut keys = Keystrokes::default();
    let events = vec![text("a"), press(Key::Q, Key::Q), press(Key::C, Key::I)];
    let mut raw = RawInput { events, latin_layout_chars: vec![(Key::Q, '\''), (Key::I, 'c')], ..Default::default() };
    assert!(keys.split(&mut raw, Place::Field, false, 1));
    assert_eq!((raw.events.len(), raw.latin_layout_chars.len()), (1, 0));
    // Hidden: the untaken input comes back, with a new key.
    raw.events.push(press(Key::S, Key::O));
    raw.latin_layout_chars.push((Key::O, 's'));
    keys.split(&mut raw, Place::Field, false, 1);
    let mut got = Vec::new();
    // Each shortcut may open a field: the next one comes two empty frames later.
    for pass in 2..12 {
        let mut raw = RawInput::default();
        keys.split(&mut raw, Place::Field, false, pass);
        if !raw.events.is_empty() {
            got.push((raw.events.len(), raw.latin_layout_chars));
        }
    }
    assert_eq!(got, [(1, vec![(Key::Q, '\'')]), (1, vec![(Key::I, 'c')]), (1, vec![(Key::O, 's')])]);
}

/// Holding the space bar pans a canvas: its repeats come one by one and must not queue up.
#[test]
fn a_key_held_over_many_frames_is_not_delayed() {
    for (held, text_first) in [(Key::Space, true), (Key::Space, false), (Key::Enter, true)] {
        let mut keys = Keystrokes::default();
        for pass in 0..20 {
            let mut raw = vec![key(held, true, Modifiers::NONE)];
            if held == Key::Space {
                raw.insert(usize::from(!text_first), text(" "));
            }
            let sent = raw.clone();
            assert!(!split(&mut keys, &mut raw, Place::Keys, false, pass), "{held:?}");
            assert_eq!(raw, sent);
        }
        // Its release may go to another window: the next press is a new one and waits for a field.
        split(&mut keys, &mut vec![Event::WindowFocused(false)], Place::Keys, false, 20);
        let mut raw = if held == Key::Space { vec![text(" "), key(held, true, Modifiers::NONE)] } else { vec![key(held, true, Modifiers::NONE)] };
        assert!(split(&mut keys, &mut raw, Place::Keys, false, 21), "{held:?}");
    }
}

#[test]
fn a_hidden_window_takes_nothing_twice_and_in_order() {
    for given_back in [true, false] {
        let mut keys = Keystrokes::default();
        let all = [text("1"), key(Key::Enter, true, Modifiers::NONE), text("2"), text("3")];
        let mut raw = all[..3].to_vec();
        assert!(split(&mut keys, &mut raw, Place::Field, false, 7));
        assert_eq!(raw, all[..1]);
        // No pass has run: the host comes back with the untaken input or keeps it, and with a new letter.
        if !given_back {
            raw.clear();
        }
        raw.push(all[3].clone());
        assert!(!split(&mut keys, &mut raw, Place::Field, false, 7), "a hidden window is not kept busy");
        assert_eq!(raw, all[..usize::from(given_back)]);
        let mut taken = all[..1].to_vec();
        for pass in 8..12 {
            raw.clear();
            split(&mut keys, &mut raw, Place::Field, false, pass);
            taken.append(&mut raw);
        }
        assert_eq!(taken, all);
    }
}

#[test]
fn one_keystroke_in_a_frame_is_never_delayed_in_a_field() {
    let mut keys = Keystrokes::default();
    for (pass, stroke) in typed("ab\ncd\te<f", false).into_iter().enumerate() {
        let mut raw = stroke.clone();
        assert!(!split(&mut keys, &mut raw, Place::Field, false, pass as u64));
        assert_eq!(raw, stroke);
    }
}

/// How a form reads Enter and Tab.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// egui's own fields and focus.
    Plain,
    /// The key is taken out of the frame before the field is drawn.
    TakenBefore,
    /// Tab is taken out of the frame after the field was drawn; Enter ends the field, as egui does it.
    TakenAfter,
}

/// Three fields. Enter stores the field's text and opens the next one `opens_after` frames later.
struct Form {
    kind: Kind,
    opens_after: u32,
    fields: [String; 3],
    /// The field to open, and the frames until then.
    open: Option<(usize, u32)>,
    /// Letters no field took: an app would read them as shortcuts.
    strayed: String,
}

impl Form {
    fn show(&mut self, ui: &mut egui::Ui) {
        let ids = [0, 1, 2].map(|i| Id::unique(("field", i)));
        if let Some((field, frames)) = self.open {
            self.open = (frames > 0).then(|| (field, frames - 1));
            if frames == 0 {
                ui.memory_mut(|m| m.request_focus(ids[field]));
            }
        }
        if ui.memory(|m| m.focused()).is_none() {
            ui.input(|i| i.events.iter().for_each(|e| if let Event::Text(t) = e { self.strayed.push_str(t) }));
        }
        for (i, id) in ids.into_iter().enumerate() {
            let mut take = |ui: &mut egui::Ui| {
                if !ui.memory(|m| m.has_focus(id)) {
                    return false;
                }
                let next = ui.input_mut(|input| {
                    let shift = input.modifiers.shift;
                    if input.consume_key(Modifiers::NONE, Key::Enter) {
                        Some(i + 1)
                    } else if input.consume_key(Modifiers::NONE, Key::Tab) {
                        if shift { i.checked_sub(1) } else { Some(i + 1) }
                    } else {
                        None
                    }
                });
                if let Some(next) = next {
                    ui.memory_mut(|m| m.surrender_focus(id));
                    self.open = (next < 3).then_some((next, self.opens_after));
                }
                next.is_some()
            };
            let taken = self.kind == Kind::TakenBefore && take(ui);
            let field = ui.add(TextEdit::singleline(&mut self.fields[i]).id(id).lock_focus(self.kind != Kind::Plain));
            if self.kind == Kind::TakenAfter && !taken {
                take(ui);
            }
            // egui ends the field at Enter itself.
            if self.kind != Kind::TakenBefore && field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.open = (i < 2).then_some((i + 1, self.opens_after));
            }
        }
    }
}

/// What the fields hold after `strokes`, with `per_frame` of them in each frame.
fn filled(kind: Kind, opens_after: u32, strokes: &[Vec<Event>], per_frame: usize, repaired: bool) -> ([String; 3], String) {
    let ctx = Context::default();
    let mut form = Form { kind, opens_after, fields: Default::default(), open: Some((0, 0)), strayed: String::new() };
    let mut keys = Keystrokes::default();
    let mut frame = |events: Vec<Event>| {
        let mut raw = RawInput { events, ..Default::default() };
        if repaired {
            keys.hand_over(&ctx, &mut raw, Place::of(&ctx));
        }
        ctx.run_ui(raw, |ui| form.show(ui)).textures_delta.clear();
    };
    (0..3).for_each(|_| frame(Vec::new()));
    strokes.chunks(per_frame).for_each(|s| frame(s.concat()));
    (0..80).for_each(|_| frame(Vec::new()));
    (form.fields, form.strayed)
}

/// Every speed gives `expected` with the repair, and all keys in one frame do not without it.
fn check(kind: Kind, opens_after: u32, strokes: &[Vec<Event>], expected: [&str; 3]) {
    let expected = (expected.map(String::from), String::new());
    for per_frame in [1, 2, 3, 5, 100] {
        let got = filled(kind, opens_after, strokes, per_frame, true);
        assert_eq!(got, expected, "{kind:?}, opens after {opens_after}, {per_frame} in a frame");
    }
    assert_ne!(filled(kind, opens_after, strokes, 100, false), expected, "{kind:?}: the test does not see the fault");
}

/// A letter opens an editor that keeps Tab for itself, as a sheet's cell does; Tab comes in the very next frame.
#[test]
fn tab_right_after_a_field_got_the_keyboard_stays_in_it() {
    let run = |repaired: bool| {
        let ctx = Context::default();
        let mut keys = Keystrokes::default();
        let (mut open, mut cell, mut other, mut tabs) = (false, String::new(), String::new(), 0);
        let mut frame = |events: Vec<Event>| {
            let mut raw = RawInput { events, ..Default::default() };
            if repaired {
                let place = if open { Place::Entry } else { Place::Cells };
                keys.hand_over(&ctx, &mut raw, place);
            }
            let mut out = ctx.run_ui(raw, |ui| {
                let id = Id::unique("cell");
                if open {
                    ui.add(TextEdit::singleline(&mut cell).id(id).lock_focus(true));
                    if ui.memory(|m| m.has_focus(id)) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab)) {
                        tabs += 1;
                    }
                } else if let Some(letter) = ui.input(|i| i.events.iter().find_map(|e| if let Event::Text(t) = e { Some(t.clone()) } else { None })) {
                    cell.push_str(&letter);
                    open = true;
                    ui.add(TextEdit::singleline(&mut cell).id(id).lock_focus(true)).request_focus();
                }
                ui.add(TextEdit::singleline(&mut other).id(Id::unique("other")));
            });
            out.textures_delta.clear();
        };
        (0..3).for_each(|_| frame(Vec::new()));
        frame(vec![text("5")]);
        frame(press(Key::Tab));
        (0..5).for_each(|_| frame(Vec::new()));
        (cell, tabs)
    };
    assert_eq!(run(true), ("5".to_owned(), 1));
    assert_ne!(run(false), ("5".to_owned(), 1), "the test does not see the fault");
}

const KINDS: [Kind; 3] = [Kind::Plain, Kind::TakenBefore, Kind::TakenAfter];

#[test]
fn enter_between_values() {
    for kind in KINDS {
        for opens_after in [0, 1] {
            for text_first in [false, true] {
                check(kind, opens_after, &typed("12\n30\n7", text_first), ["12", "30", "7"]);
                check(kind, opens_after, &typed("12\n\n7", text_first), ["12", "", "7"]);
            }
        }
    }
}

#[test]
fn tab_and_shift_tab_between_values() {
    for kind in [Kind::TakenBefore, Kind::TakenAfter] {
        for opens_after in [0, 1] {
            check(kind, opens_after, &typed("12\t30\t7", false), ["12", "30", "7"]);
            check(kind, opens_after, &typed("12\t30^4<5", false), ["125", "30", ""]);
        }
    }
    check(Kind::Plain, 0, &typed("12\t30\t7", false), ["12", "30", "7"]);
}

#[test]
fn an_input_method_and_a_paste_between_values() {
    let composed = [vec![preedit("ri")], vec![preedit(""), commit("日本")], press(Key::Enter), vec![commit("語")]];
    // Nothing between Enter and the text, not even the release.
    let direct = [vec![text("1")], vec![key(Key::Enter, true, Modifiers::NONE)], vec![commit("語")]];
    let pasted = [vec![Event::Paste("12".into())], press(Key::Enter), vec![Event::Paste("30".into())]];
    for kind in KINDS {
        for opens_after in [0, 1] {
            check(kind, opens_after, &composed, ["日本", "語", ""]);
            check(kind, opens_after, &direct, ["1", "語", ""]);
            check(kind, opens_after, &pasted, ["12", "30", ""]);
        }
    }
}

/// Ctrl+F while a text is open: the search field gets the keyboard `opens_after` frames after the one that shows it.
fn searched(opens_after: u32, per_frame: usize, what: &[Vec<Event>], repaired: bool) -> (String, String) {
    let ctx = Context::default();
    let (slide, search) = (Id::unique("slide"), Id::unique("search"));
    let (mut slide_text, mut search_text, mut open) = (String::new(), String::new(), None::<u32>);
    let mut keys = Keystrokes::default();
    let mut frame = |events: Vec<Event>, start: bool| {
        let mut raw = RawInput { events, ..Default::default() };
        if repaired {
            keys.hand_over(&ctx, &mut raw, Place::of(&ctx));
        }
        let mut out = ctx.run_ui(raw, |ui| {
            if start {
                ui.memory_mut(|m| m.request_focus(slide));
            }
            ui.add(TextEdit::singleline(&mut slide_text).id(slide));
            if let Some(frames) = &mut open {
                if *frames == 0 {
                    ui.memory_mut(|m| m.request_focus(search));
                }
                *frames = frames.saturating_sub(1);
                ui.add(TextEdit::singleline(&mut search_text).id(search));
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::F)) {
                open = Some(opens_after);
            }
        });
        out.textures_delta.clear();
    };
    (0..3).for_each(|i| frame(Vec::new(), i == 0));
    let find = vec![Event::ModifiersChanged(Modifiers::CTRL), key(Key::F, true, Modifiers::CTRL), key(Key::F, false, Modifiers::CTRL)];
    let strokes = [typed("ab", false), vec![find, vec![Event::ModifiersChanged(Modifiers::NONE)]], what.to_vec()].concat();
    strokes.chunks(per_frame).for_each(|s| frame(s.concat(), false));
    (0..40).for_each(|_| frame(Vec::new(), false));
    (slide_text, search_text)
}

#[test]
fn what_follows_ctrl_f_goes_into_the_search() {
    let expected = ("ab".to_owned(), "needle".to_owned());
    let paste = vec![Event::ModifiersChanged(Modifiers::CTRL), key(Key::V, true, Modifiers::CTRL), Event::Paste("needle".into())];
    for what in [typed("needle", false), vec![vec![Event::Paste("needle".into())]], vec![paste]] {
        for opens_after in [0, 1] {
            for per_frame in [1, 2, 3, 5, 100] {
                assert_eq!(searched(opens_after, per_frame, &what, true), expected, "opens after {opens_after}, {per_frame} in a frame");
            }
            assert_ne!(searched(opens_after, 100, &what, false), expected, "the test does not see the fault");
        }
    }
}

#[test]
fn an_editing_shortcut_delays_nothing() {
    let mut keys = Keystrokes::default();
    let events = [key(Key::A, true, Modifiers::CTRL), text("x"), key(Key::Backspace, true, Modifiers::NONE), text("y")];
    for (pass, event) in events.into_iter().enumerate() {
        let mut raw = vec![event.clone()];
        assert!(!split(&mut keys, &mut raw, Place::Field, false, pass as u64));
        assert_eq!(raw, [event]);
    }
}
