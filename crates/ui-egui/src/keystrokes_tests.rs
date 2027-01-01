//! Every test of a form also runs without the repair and must go wrong there.
//!
//! The seeded checks exercise pacing, not changes to native input semantics. Named exceptions:
//! `a_physical_hold_survives_two_idle_frames_but_pacing_does_not` keeps hold state;
//! The non-text and clipboard controls pin the original co-batches;
//! `a_waiting_shortcut_is_released_with_its_cmd_key` covers the intentional synthetic release.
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

/// The events of typing `keys`: `\n` is Enter, `\t` Tab, `^` Shift+Tab, `<` Backspace, `>` the right arrow. A browser's canvas sends a
/// letter's text before its key, every other source after it.
fn typed(keys: &str, text_first: bool) -> Vec<Vec<Event>> {
    let stroke = |c: char| match c {
        '\n' => press(Key::Enter),
        '\t' => press(Key::Tab),
        '^' => shifted(Key::Tab),
        '<' => press(Key::Backspace),
        '>' => press(Key::ArrowRight),
        _ => {
            let k = if c == ' ' { Some(Key::Space) } else { Key::from_name(&c.to_string()) };
            let Some(k) = k else { return vec![text(&c.to_string())] };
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

fn primary(pos: egui::Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

fn click() -> Vec<Event> {
    let pos = egui::pos2(150.0, 250.0);
    vec![Event::PointerMoved(pos), primary(pos, true), primary(pos, false)]
}

fn chord(k: Key) -> Vec<Event> {
    let ctrl = Modifiers::CTRL;
    vec![Event::ModifiersChanged(ctrl), key(k, true, ctrl), key(k, false, ctrl), Event::ModifiersChanged(Modifiers::NONE)]
}

#[test]
fn a_click_and_an_arrow_share_the_original_frame_in_both_orders() {
    let arrow = press(Key::ArrowRight);
    for events in [[click(), arrow.clone()].concat(), [arrow, click()].concat()] {
        assert_eq!(frames(&events, Place::Keys), [events]);
    }
}

#[test]
fn a_drag_escape_and_release_share_the_original_frame_in_both_orders() {
    let (from, to) = (egui::pos2(150.0, 250.0), egui::pos2(150.0, 270.0));
    let drag = vec![Event::PointerMoved(from), primary(from, true), Event::PointerMoved(to)];
    let release = vec![primary(to, false)];
    let escape = press(Key::Escape);
    for events in [[drag.clone(), escape.clone(), release.clone()].concat(), [drag, release, escape].concat()] {
        assert_eq!(frames(&events, Place::Keys), [events]);
    }
}

#[test]
fn shortcuts_and_focus_changes_stay_on_their_side_of_typed_text() {
    for text_first in [false, true] {
        let letters = typed("ax", text_first).concat();
        for action in [chord(Key::A), press(Key::Tab), click()] {
            for text_before_action in [false, true] {
                let all = if text_before_action { [letters.clone(), action.clone()].concat() } else { [action.clone(), letters.clone()].concat() };
                let expected = if text_before_action && action == chord(Key::A) {
                    // While typing, the neutral modifier edge gets its own pass, as on the old splitter.
                    let edge = action.len() - 1;
                    vec![letters.clone(), action[..edge].to_vec(), action[edge..].to_vec()]
                } else if text_before_action {
                    vec![letters.clone(), action.clone()]
                } else if action == chord(Key::A) {
                    // The neutral modifier state goes with the following input, not the Ctrl+A chord.
                    let edge = action.len() - 1;
                    vec![action[..edge].to_vec(), [action[edge..].to_vec(), letters.clone()].concat()]
                } else {
                    // Tab or click can close the old field; keep its one empty handoff pass.
                    vec![action.clone(), Vec::new(), letters.clone()]
                };
                assert_eq!(frames(&all, Place::Field), expected, "text before action: {text_before_action}, text before physical key: {text_first}");
            }
        }
    }
}

#[test]
fn a_click_and_its_arrow_do_not_split_after_text() {
    let letters = typed("ax", true).concat();
    let click_arrow = [click(), press(Key::ArrowRight)].concat();
    let events = [letters.clone(), click_arrow.clone()].concat();
    assert_eq!(frames(&events, Place::Keys), [letters.clone(), click_arrow.clone()]);

    let mut keys = Keystrokes::default();
    let mut sent = Vec::new();
    for (pass, expected) in [letters, click_arrow].into_iter().enumerate() {
        let mut raw = expected.clone();
        assert!(!split(&mut keys, &mut raw, Place::Keys, false, pass as u64));
        assert_eq!(raw, expected, "the same grouping when the text was in the preceding pass");
        sent.extend(raw);
    }
    assert_eq!(sent, events);
}

#[test]
fn a_later_click_and_escape_cannot_overtake_waiting_text() {
    let click_arrow = [click(), press(Key::ArrowRight)].concat();
    let letters = typed("ax", false).concat();
    let click_escape = [click(), press(Key::Escape)].concat();
    let expected = [click_arrow.clone(), Vec::new(), Vec::new(), letters.clone(), click_escape.clone()];
    assert_eq!(frames(&expected.concat(), Place::Keys), expected);

    let mut keys = Keystrokes::default();
    let mut delivered = Vec::new();
    let incoming = [[click_arrow, letters].concat(), click_escape, Vec::new(), Vec::new(), Vec::new()];
    let original = incoming.concat();
    for (pass, (mut raw, want)) in incoming.into_iter().zip(expected).enumerate() {
        assert_eq!(split(&mut keys, &mut raw, Place::Keys, false, pass as u64), pass < 4);
        assert_eq!(raw, want, "frame {pass}");
        delivered.extend(raw);
    }
    assert_eq!(delivered, original);
}

#[test]
fn a_text_free_prefix_keeps_its_strongest_opener() {
    let letters = typed("ax", true).concat();
    for (prefix, place) in [
        ([click(), press(Key::End)].concat(), Place::Keys),
        ([press(Key::Tab), press(Key::ArrowRight)].concat(), Place::Keys),
        ([chord(Key::F), press(Key::ArrowRight)].concat(), Place::Field),
    ] {
        let all = [prefix.clone(), letters.clone()].concat();
        assert_eq!(frames(&all, place), [prefix, Vec::new(), Vec::new(), letters.clone()]);
    }
}

#[test]
fn a_canvas_space_starts_no_frame_of_its_own_when_it_leads_typed_text() {
    for text_first in [false, true] {
        let click = click();
        let letters = typed(" x", text_first).concat();
        let all = [click.clone(), letters.clone()].concat();
        assert_eq!(frames(&all, Place::Keys), [click, Vec::new(), Vec::new(), letters]);

        let space = typed(" ", text_first).concat();
        let select_all = chord(Key::A);
        let all = [select_all.clone(), space.clone()].concat();
        let edge = select_all.len() - 1;
        let want = [select_all[..edge].to_vec(), [select_all[edge..].to_vec(), space.clone()].concat()];
        for place in [Place::Field, Place::Cells, Place::Entry] {
            assert_eq!(frames(&all, place), want);
        }
        let all = [space, press(Key::Enter)].concat();
        assert_eq!(frames(&all, Place::Keys), [all]);
    }
}

#[test]
fn clipboard_flushes_text_shift_arrow_and_cut_together_in_callback_order() {
    let letters = typed("ax", true).concat();
    let tail = [shifted(Key::ArrowRight), vec![Event::Cut]].concat();
    for waiting in [false, true] {
        let ctx = Context::default();
        let mut keys = Keystrokes::default();
        let mut delivered = Vec::new();
        let mut incoming = letters.clone();
        if waiting {
            let tab = press(Key::Tab);
            let mut raw = RawInput { events: [tab.clone(), letters.clone()].concat(), ..Default::default() };
            keys.hand_over(&ctx, &mut raw, Place::Keys);
            assert_eq!(raw.events, tab);
            assert!(!keys.waiting.is_empty());
            delivered.extend(raw.events.iter().cloned());
            ctx.run_ui(raw, |_| {}).textures_delta.clear();
            incoming.clear();
        }
        let mut raw = RawInput { events: [incoming, tail.clone()].concat(), ..Default::default() };
        keys.hand_over_clipboard(&ctx, &mut raw);
        assert_eq!(raw.events, [letters.clone(), tail.clone()].concat(), "waiting prefix: {waiting}");
        assert!(keys.waiting.is_empty());
        delivered.extend(raw.events);
        let prefix = if waiting { press(Key::Tab) } else { Vec::new() };
        assert_eq!(delivered, [prefix, letters.clone(), tail.clone()].concat());
    }
}

#[test]
fn a_primary_release_waits_for_a_field_but_does_not_require_one() {
    for (before, field_appears) in [(Place::Keys, true), (Place::Cells, true), (Place::Keys, false)] {
        let mut keys = Keystrokes::default();
        // A fresh queue represents a drag after all of the press's pacing has expired.
        let release = click().pop().unwrap();
        let mut raw = vec![release.clone()];
        assert!(!split(&mut keys, &mut raw, before, false, 0));
        assert_eq!(raw, [release]);

        let letters = typed("azx", true).concat();
        raw = letters.clone();
        // Cells can take direct typing; a handoff to another field reports Keys until it has focus.
        assert!(split(&mut keys, &mut raw, Place::Keys, false, 1));
        assert!(raw.is_empty(), "the release starts the bounded wait");
        if !field_appears {
            assert!(split(&mut keys, &mut raw, Place::Keys, false, 2));
            assert!(raw.is_empty());
            assert!(keys.pacing.is_none());
        }
        let (place, pass) = if field_appears { (Place::Field, 2) } else { (Place::Keys, 3) };
        assert!(!split(&mut keys, &mut raw, place, field_appears, pass));
        assert_eq!(raw, letters, "the queue stays FIFO whether or not the field took focus");
    }
}

/// A repeatable generator, with no extra dependencies and a finite workload in every test.
struct Seed(u64);

impl Seed {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 32) as usize % limit
    }

    fn place(&mut self) -> Place {
        [Place::Field, Place::Keys, Place::Cells, Place::Entry][self.below(4)]
    }

    fn stroke(&mut self) -> Vec<Event> {
        match self.below(15) {
            0 => typed("a", self.below(2) == 0).concat(),
            1 => typed(" ", self.below(2) == 0).concat(),
            2 => press(Key::Tab),
            3 => shifted(Key::Tab),
            4 => press(Key::Enter),
            5 => press(Key::End),
            6 => click(),
            7 => vec![Event::Paste("pi".into())],
            8 | 9 => {
                let paste = self.below(2) == 0;
                let k = if paste { Key::V } else { Key::F };
                let ctrl = Modifiers::CTRL;
                let mut events = vec![Event::ModifiersChanged(ctrl), key(k, true, ctrl)];
                if paste {
                    events.push(Event::Paste("paste".into()));
                }
                // Native input reports this release. Missing browser Cmd releases have their own test.
                events.extend([key(k, false, ctrl), Event::ModifiersChanged(Modifiers::NONE)]);
                events
            }
            10 => {
                let mut repeat = key(Key::Backspace, true, Modifiers::NONE);
                if let Event::Key { repeat, .. } = &mut repeat {
                    *repeat = true;
                }
                vec![key(Key::Backspace, true, Modifiers::NONE), repeat, key(Key::Backspace, false, Modifiers::NONE)]
            }
            11 => vec![Event::WindowFocused(false)],
            12 => vec![preedit("ri"), commit("日")],
            13 => [click(), press(Key::End)].concat(),
            _ => Vec::new(),
        }
    }

    fn independent_action(&mut self) -> Vec<Event> {
        match self.below(7) {
            0 => press(Key::Tab),
            1 => press(Key::Enter),
            2 => press(Key::End),
            3 => typed(" ", self.below(2) == 0).concat(),
            4 => vec![key(Key::F, true, Modifiers::CTRL), key(Key::F, false, Modifiers::CTRL)],
            5 => click(),
            _ => vec![Event::WindowFocused(false)],
        }
    }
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
    // Between them an empty frame, in which a field that Enter closed loses the keyboard.
    assert_eq!(frames(&after_enter, Place::Field), [press(Key::Enter), Vec::new(), field[..2].to_vec()]);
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
    // An idle, text-free batch keeps the original input; after text, arrows are still paced.
    assert_eq!(frames(&arrows, Place::Entry), std::slice::from_ref(&arrows));
    let typing = [vec![text("x")], arrows].concat();
    assert_eq!(frames(&typing, Place::Entry).iter().filter(|f| !f.is_empty()).count(), 4, "the first arrow after text closes the cell");
    let held = vec![[text("x"), key(Key::X, true, Modifiers::NONE)]; 9].concat();
    assert_eq!(frames(&held, Place::Cells).len(), 1);
    assert_eq!(frames(&typed("xx", true).concat(), Place::Cells).len(), 2, "pressed twice");
    // Two idle key-only taps stay together; within typing, preserve the separate editing steps.
    let taps = typed("<<", true).concat();
    assert_eq!(frames(&taps, Place::Field), std::slice::from_ref(&taps));
    assert_eq!(frames(&[vec![text("x")], taps].concat(), Place::Field).len(), 3);
}

#[test]
fn key_only_steps_keep_the_original_frame() {
    // These commands had no typing to pace; the original saw each pair in one frame.
    for (a, b) in [(press(Key::Tab), press(Key::Enter)), (chord(Key::A), press(Key::Delete))] {
        for batch in [[a.clone(), b.clone()].concat(), [b, a].concat()] {
            assert_eq!(frames(&batch, Place::Keys), [batch]);
        }
    }
}

#[test]
fn a_shortcut_keeps_its_modifiers_and_its_clipboard() {
    let copy = [key(Key::C, true, Modifiers::CTRL), Event::Copy, key(Key::C, false, Modifiers::CTRL), Event::ModifiersChanged(Modifiers::NONE)];
    // With no typing, releasing Ctrl no longer splits a copy's input frame.
    assert_eq!(frames(&copy, Place::Field), [copy.to_vec()]);
    let cut = [key(Key::Delete, true, Modifiers::SHIFT), Event::Cut];
    assert_eq!(frames(&cut, Place::Keys).len(), 1);
    let paste = [text("a"), Event::Paste("b".into()), key(Key::Enter, true, Modifiers::NONE), Event::Paste("c".into())];
    assert_eq!(frames(&paste, Place::Field), [&paste[..1], &paste[1..2], &paste[2..3], &[], &paste[3..]]);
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
        // Its release may go to another window. Blur must end the held run, but the next
        // isolated press has no preceding text to wait for.
        assert_eq!(keys.held, Some(held));
        split(&mut keys, &mut vec![Event::WindowFocused(false)], Place::Keys, false, 20);
        assert_eq!(keys.held, None);
        let mut raw = if held == Key::Space { vec![text(" "), key(held, true, Modifiers::NONE)] } else { vec![key(held, true, Modifiers::NONE)] };
        let sent = raw.clone();
        assert!(!split(&mut keys, &mut raw, Place::Keys, false, 21), "{held:?}");
        assert_eq!(raw, sent, "{held:?}");
        assert_eq!(keys.held, Some(held));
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
        split(&mut keys, &mut raw, Place::Field, false, 7);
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
fn a_hidden_window_is_not_kept_busy_but_goes_on_once_it_is_shown() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let (ctx, asked) = (Context::default(), Arc::new(AtomicUsize::new(0)));
    let count = asked.clone();
    ctx.set_request_repaint_callback(move |_| _ = count.fetch_add(1, Ordering::Relaxed));
    let pass = |raw: RawInput| ctx.run_ui(raw, |_| {}).textures_delta.clear();
    (0..4).for_each(|_| pass(RawInput::default()));
    let mut keys = Keystrokes::default();
    let mut raw = RawInput { events: vec![text("1"), key(Key::Enter, true, Modifiers::NONE)], ..Default::default() };
    let mut hook = |raw: &mut RawInput, shown: bool| {
        raw.viewports.entry(ViewportId::ROOT).or_default().occluded = Some(!shown);
        raw.viewports.entry(ViewportId::ROOT).or_default().minimized = Some(false);
        let before = asked.load(Ordering::Relaxed);
        keys.hand_over(&ctx, raw, Place::Field);
        asked.load(Ordering::Relaxed) > before
    };
    assert!(!hook(&mut raw, false) && !hook(&mut raw, false), "hidden");
    assert!(hook(&mut raw, true), "shown: Enter still waits");
    assert_eq!(raw.events, [text("1")]);
    pass(raw);
    let mut raw = RawInput::default();
    assert!(!hook(&mut raw, true));
    assert_eq!(raw.events, [key(Key::Enter, true, Modifiers::NONE)]);
}

#[test]
fn one_keystroke_in_a_frame_is_never_delayed_in_a_field() {
    let mut keys = Keystrokes::default();
    let mut pass = 0;
    let mut hand = |stroke: &[Event], delayed: bool| {
        let mut raw = stroke.to_vec();
        pass += 1;
        assert_eq!(split(&mut keys, &mut raw, Place::Field, false, pass), delayed);
        assert_eq!(raw, stroke[..if delayed { 0 } else { stroke.len() }]);
    };
    for stroke in typed("ab\n.cd\t.e<f", false) {
        // A pause: nobody types a letter in the very next frame after Enter.
        let pause = stroke.contains(&text("."));
        hand(if pause { &[] } else { &stroke }, false);
    }
    // If one does, it waits for that frame, because Enter may have closed the field.
    hand(&press(Key::Enter), false);
    let letter = typed("a", false).concat();
    hand(&letter, true);
    let mut raw = Vec::new();
    assert!(!split(&mut keys, &mut raw, Place::Field, false, 100));
    assert_eq!(raw, letter);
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
    /// One field at a time is there, and it keeps the focus when Enter or Tab closes it: egui takes that only a frame later.
    KeepsFocus,
}

/// Three fields. Enter stores the field's text and opens the next one `opens_after` frames later.
struct Form {
    kind: Kind,
    opens_after: u32,
    fields: [String; 3],
    /// The field to open, and the frames until then.
    open: Option<(usize, u32)>,
    /// The only field there, for [`Kind::KeepsFocus`].
    shown: Option<usize>,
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
                self.shown = Some(field);
            }
        }
        if ui.memory(|m| m.focused()).is_none() {
            ui.input(|i| {
                i.events.iter().for_each(|e| {
                    if let Event::Text(t) = e {
                        self.strayed.push_str(t)
                    }
                })
            });
        }
        for (i, id) in ids.into_iter().enumerate() {
            if self.kind == Kind::KeepsFocus && self.shown != Some(i) {
                continue;
            }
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
                    if self.kind == Kind::KeepsFocus {
                        self.shown = None;
                    } else {
                        ui.memory_mut(|m| m.surrender_focus(id));
                    }
                    self.open = (next < 3).then_some((next, self.opens_after));
                }
                next.is_some()
            };
            let before = matches!(self.kind, Kind::TakenBefore | Kind::KeepsFocus);
            let taken = before && take(ui);
            let field = ui.add(TextEdit::singleline(&mut self.fields[i]).id(id).lock_focus(self.kind != Kind::Plain));
            if self.kind == Kind::TakenAfter && !taken {
                take(ui);
            }
            // egui ends the field at Enter itself.
            if !before && field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.open = (i < 2).then_some((i + 1, self.opens_after));
            }
        }
    }
}

/// Simulate two hidden hooks and the hook that shows the window, all on the same pending pass.
fn hook(keys: &mut Keystrokes, ctx: &Context, raw: &mut RawInput, place: Place, replay_empty: bool) {
    let occluded = |raw: &mut RawInput, hidden| {
        let info = raw.viewports.entry(ViewportId::ROOT).or_default();
        info.occluded = Some(hidden);
        info.minimized = Some(false);
    };
    if replay_empty {
        occluded(raw, true);
    }
    keys.hand_over(ctx, raw, place);
    let waiting_on_empty_pass = replay_empty && raw.events.is_empty() && !keys.waiting.is_empty();
    if waiting_on_empty_pass {
        keys.hand_over(ctx, raw, place);
    }
    if replay_empty {
        occluded(raw, false);
    }
    if waiting_on_empty_pass {
        keys.hand_over(ctx, raw, place);
    }
}

/// What the fields hold after `strokes`, with `per_frame` of them in each frame.
fn filled(kind: Kind, opens_after: u32, strokes: &[Vec<Event>], per_frame: usize, repaired: bool) -> ([String; 3], String) {
    let ctx = Context::default();
    let mut form = Form { kind, opens_after, fields: Default::default(), open: Some((0, 0)), shown: None, strayed: String::new() };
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
    let run = |opener: &str, repaired: bool, replay_empty: bool| {
        let ctx = Context::default();
        let mut keys = Keystrokes::default();
        let (mut open, mut cell, mut other, mut tabs) = (false, String::new(), String::new(), 0);
        let mut frame = |events: Vec<Event>| {
            let mut raw = RawInput { events, ..Default::default() };
            if repaired {
                let place = if open { Place::Entry } else { Place::Cells };
                hook(&mut keys, &ctx, &mut raw, place, replay_empty);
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
        frame(vec![text(opener)]);
        frame(press(Key::Tab));
        (0..5).for_each(|_| frame(Vec::new()));
        (cell, tabs)
    };
    for opener in ["5", " "] {
        let expected = (opener.to_owned(), 1);
        for replay_empty in [false, true] {
            assert_eq!(run(opener, true, replay_empty), expected, "opener: {opener:?}, hidden replay: {replay_empty}");
        }
        assert_ne!(run(opener, false, false), expected, "the test does not see the fault for {opener:?}");
    }
}

const KINDS: [Kind; 4] = [Kind::Plain, Kind::TakenBefore, Kind::TakenAfter, Kind::KeepsFocus];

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
    for kind in [Kind::TakenBefore, Kind::TakenAfter, Kind::KeepsFocus] {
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
fn searched(before: &str, opens_after: u32, per_frame: usize, what: &[Vec<Event>], repaired: bool, replay_empty: bool) -> (String, String) {
    let ctx = Context::default();
    let (slide, search) = (Id::unique("slide"), Id::unique("search"));
    let (mut slide_text, mut search_text, mut open) = (String::new(), String::new(), None::<u32>);
    let mut keys = Keystrokes::default();
    let mut frame = |events: Vec<Event>, start: bool| {
        let mut raw = RawInput { events, ..Default::default() };
        if repaired {
            hook(&mut keys, &ctx, &mut raw, Place::of(&ctx), replay_empty);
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
    let strokes = [typed(before, false), vec![find, vec![Event::ModifiersChanged(Modifiers::NONE)]], what.to_vec()].concat();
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
                assert_eq!(searched("ab", opens_after, per_frame, &what, true, false), expected, "opens after {opens_after}, {per_frame} in a frame");
            }
            assert_ne!(searched("ab", opens_after, 100, &what, false, false), expected, "the test does not see the fault");
        }
    }
}

#[test]
fn a_paste_attached_to_ctrl_v_waits_for_a_search_opened_from_idle() {
    let paste = vec![Event::ModifiersChanged(Modifiers::CTRL), key(Key::V, true, Modifiers::CTRL), Event::Paste("needle".into())];
    let expected = (String::new(), "needle".to_owned());
    assert_eq!(searched("", 1, 100, std::slice::from_ref(&paste), true, false), expected);
    assert_ne!(searched("", 1, 100, &[paste], false, false), expected);
}

#[test]
fn hidden_replays_do_not_age_an_empty_handoff_before_search_opens() {
    let paste = vec![Event::ModifiersChanged(Modifiers::CTRL), key(Key::V, true, Modifiers::CTRL), Event::Paste("needle".into())];
    let expected = (String::new(), "needle".to_owned());
    assert_eq!(searched("", 1, 100, &[paste], true, true), expected);
}

#[test]
fn tab_and_shift_tab_are_not_held_by_a_modifier_release() {
    let mut keys = Keystrokes::default();
    let mut delivered = Vec::new();
    let mut sent = Vec::new();
    for (pass, stroke) in [shifted(Key::Tab), press(Key::Tab), shifted(Key::Tab), press(Key::Tab)].into_iter().enumerate() {
        let down = stroke.iter().find(|event| is_press(event)).unwrap().clone();
        sent.extend(stroke.iter().cloned());
        let mut raw = stroke;
        split(&mut keys, &mut raw, Place::Keys, false, pass as u64);
        assert!(raw.contains(&down), "each Tab down reaches its own frame: {raw:?}");
        delivered.extend(raw);
    }
    for pass in 4..8 {
        let mut raw = Vec::new();
        split(&mut keys, &mut raw, Place::Keys, false, pass);
        delivered.extend(raw);
    }
    assert_eq!(delivered, sent);
}

#[test]
fn return_space_and_shortcuts_do_not_wait_for_an_unrelated_opener() {
    let ctrl = Modifiers::CTRL;
    let find = vec![Event::ModifiersChanged(ctrl), key(Key::F, true, ctrl), key(Key::F, false, ctrl), Event::ModifiersChanged(Modifiers::NONE)];
    for (place, new_field) in [(Place::Keys, false), (Place::Field, true)] {
        for action in [press(Key::Enter), typed(" ", false).concat(), find.clone()] {
            let mut keys = Keystrokes::default();
            let mut opener = find.clone();
            split(&mut keys, &mut opener, Place::Keys, false, 0);
            let mut raw = action.clone();
            split(&mut keys, &mut raw, place, new_field, 1);
            assert!(raw.iter().any(is_press), "{action:?} waited in {place:?}");
            let mut rest = Vec::new();
            for pass in 2..6 {
                let mut raw = Vec::new();
                split(&mut keys, &mut raw, place, false, pass);
                rest.extend(raw);
            }
            assert_eq!([opener, raw, rest].concat(), [find.clone(), action].concat());
        }
    }
}

#[test]
fn end_stays_in_the_same_text_free_frame_as_its_click() {
    let click = click();
    let end = press(Key::End);
    for events in [[click.clone(), end.clone()].concat(), [click[..2].to_vec(), end.clone(), click[2..].to_vec()].concat(), [end, click].concat()] {
        for place in [Place::Field, Place::Keys] {
            assert_eq!(frames(&events, place), std::slice::from_ref(&events));

            let mut keys = Keystrokes::default();
            let mut raw = vec![text("a")];
            assert!(!split(&mut keys, &mut raw, Place::Field, false, 0));
            let mut raw = press(Key::Enter);
            assert!(!split(&mut keys, &mut raw, Place::Field, false, 1));
            assert!(keys.pacing.is_some_and(|p| p.text_handoff));
            for pass in 2..8 {
                assert!(!split(&mut keys, &mut Vec::new(), place, false, pass));
            }
            let mut raw = events.clone();
            assert!(!split(&mut keys, &mut raw, place, false, 8));
            assert_eq!(raw, events, "the earlier text handoff has expired");
        }
    }
}

#[test]
fn seeded_mixed_frames_conserve_input_and_expire_pacing() {
    for seed in 1..=2048 {
        let (mut rng, mut keys) = (Seed(seed), Keystrokes::default());
        let (mut sent, mut delivered, mut pass) = (Vec::new(), Vec::new(), 0);
        for _ in 0..(6 + rng.below(13)) {
            let mut raw: Vec<_> = (0..rng.below(7)).flat_map(|_| rng.stroke()).collect();
            sent.extend(raw.iter().cloned());
            split(&mut keys, &mut raw, rng.place(), rng.below(2) == 0, pass);
            if rng.below(3) == 0 {
                let age = keys.pacing.map(|p| p.idle);
                for (returns_input, retained) in [(true, raw.clone()), (false, Vec::new())] {
                    let mut extra = rng.stroke();
                    if !returns_input && !raw.is_empty() {
                        // The host that keeps the handoff returns only fresh input. Give that
                        // input a distinct prefix: the hook recognizes a returned batch by prefix.
                        extra.insert(0, Event::Zoom(1.0 + pass as f32 / 64.0));
                    }
                    sent.extend(extra.iter().cloned());
                    let mut replay = [retained.clone(), extra].concat();
                    split(&mut keys, &mut replay, rng.place(), rng.below(2) == 0, pass);
                    assert_eq!(replay, retained, "a replay cannot redeliver or advance the frame, seed {seed}, pass {pass}");
                    assert_eq!(keys.pacing.map(|p| p.idle), age, "a replay cannot age pacing, seed {seed}, pass {pass}");
                }
            }
            delivered.extend(raw);
            pass += 1;
        }
        for _ in 0..512 {
            if keys.waiting.is_empty() {
                break;
            }
            let mut raw = Vec::new();
            split(&mut keys, &mut raw, rng.place(), rng.below(2) == 0, pass);
            delivered.extend(raw);
            pass += 1;
        }
        assert!(keys.waiting.is_empty(), "queue did not drain, seed {seed}");
        assert_eq!(delivered, sent, "event conservation and order, seed {seed}");
        assert_eq!(keys.held, None, "the generator pairs physical presses and releases, seed {seed}");

        for _ in 0..2 {
            let mut raw = Vec::new();
            assert!(!split(&mut keys, &mut raw, rng.place(), false, pass));
            assert!(raw.is_empty());
            pass += 1;
        }
        assert!(keys.pacing.is_none(), "pacing must be fresh after two idle frames, seed {seed}");

        let probe = rng.stroke();
        let place = rng.place();
        let mut rested = probe.clone();
        let mut fresh = probe;
        let rested_more = split(&mut keys, &mut rested, place, true, pass);
        let fresh_more = split(&mut Keystrokes::default(), &mut fresh, place, true, pass);
        assert_eq!((rested, rested_more), (fresh, fresh_more), "idle must make input behave like fresh, seed {seed}");
    }
}

#[test]
fn seeded_independent_actions_match_unpaced_input_without_waiting_text() {
    for seed in 1..=2048 {
        let (mut rng, mut keys) = (Seed(seed), Keystrokes::default());
        for pass in 0..8 {
            assert!(keys.waiting.is_empty());
            // No text here: even a Space is a toolbar/canvas action. The next input can arrive
            // immediately after any of these actions, with or without a separate focus change.
            let expected = rng.independent_action();
            let mut raw = expected.clone();
            assert!(!split(&mut keys, &mut raw, Place::Keys, rng.below(2) == 0, pass), "seed {seed}, pass {pass}");
            assert_eq!(raw, expected, "an independent stroke must match the unpaced input, seed {seed}, pass {pass}");
        }
        let action = rng.independent_action();
        let mut raw = action.clone();
        assert!(!split(&mut keys, &mut raw, Place::Field, true, 8), "seed {seed}");
        assert_eq!(raw, action, "an incidental editor focus change is not a text handoff, seed {seed}");
    }
}

#[test]
fn a_physical_hold_survives_two_idle_frames_but_pacing_does_not() {
    let mut keys = Keystrokes::default();
    let mut down = vec![key(Key::Enter, true, Modifiers::NONE)];
    assert!(!split(&mut keys, &mut down, Place::Keys, false, 0));
    for pass in 1..3 {
        assert!(!split(&mut keys, &mut Vec::new(), Place::Keys, false, pass));
    }
    assert!(keys.pacing.is_none());
    assert_eq!(keys.held, Some(Key::Enter));
    let mut up = vec![key(Key::Enter, false, Modifiers::NONE)];
    let expected = up.clone();
    assert!(!split(&mut keys, &mut up, Place::Keys, false, 3));
    assert_eq!(up, expected);
    assert_eq!(keys.held, None);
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

/// A sheet: a letter opens the cell, and Enter, Tab or the right arrow closes it and moves on. Like a real one it is
/// done with a frame once a letter has opened the cell, and takes the keyboard back when the cell is gone.
#[derive(Default)]
struct Sheet {
    at: (usize, usize),
    cells: std::collections::BTreeMap<(usize, usize), String>,
    /// The open cell's text, and whether it opened in this frame.
    open: Option<(String, bool)>,
}

impl Sheet {
    fn step(key: Key) -> Option<(usize, usize)> {
        match key {
            Key::Enter => Some((1, 0)),
            Key::Tab | Key::ArrowRight => Some((0, 1)),
            _ => None,
        }
    }

    fn go(&mut self, (down, right): (usize, usize)) {
        self.at = (self.at.0 + down, self.at.1 + right);
    }

    fn show(&mut self, ui: &mut egui::Ui) {
        let (grid, cell) = (Id::unique("grid"), Id::unique("cell"));
        let response = ui.interact(egui::Rect::from_min_size(egui::pos2(0.0, 100.0), egui::vec2(300.0, 300.0)), grid, egui::Sense::click());
        if response.clicked() {
            (self.at, self.open) = ((5, 5), None);
            response.request_focus();
        }
        if self.open.is_none() {
            if ui.memory(|m| m.focused()).is_none_or(|id| id == cell) {
                response.request_focus();
            }
            let all = egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
            ui.memory_mut(|m| m.set_focus_lock_filter(grid, all));
            for event in ui.input(|i| i.events.clone()) {
                match event {
                    Event::Text(text) => {
                        self.open = Some((text, true));
                        break;
                    }
                    Event::Key { key, pressed: true, .. } => Self::step(key).into_iter().for_each(|step| self.go(step)),
                    _ => {}
                }
            }
        }
        let Some((mut text, new)) = self.open.take() else { return };
        let keys = [Key::Enter, Key::Tab, Key::ArrowRight];
        let closing = keys.into_iter().find(|key| !new && ui.input_mut(|i| i.consume_key(Modifiers::NONE, *key)));
        let mut output = TextEdit::singleline(&mut text).id(cell).lock_focus(true).return_key(None).show(ui);
        if new {
            ui.memory_mut(|m| m.request_focus(cell));
            let end = egui::text::CCursor::new(text.chars().count());
            output.state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
            output.state.store(ui.ctx(), cell);
        }
        match closing.and_then(Self::step) {
            Some(step) => {
                self.cells.insert(self.at, text);
                self.go(step);
            }
            None => self.open = Some((text, false)),
        }
    }
}

/// A cell by row and column, and the text entered in it.
type EnteredCell = ((usize, usize), String);
/// What is typed, and the cells it fills.
type EntryCase<'a> = (&'a str, &'a [(usize, usize, &'a str)]);

/// The cells after `strokes`, `per_frame` of them in a frame, and the text of a cell left open. `asks_egui`: while no
/// cell is open the app takes egui's word for whether some text field has the keyboard.
fn entered(strokes: &[Vec<Event>], per_frame: usize, repaired: bool, asks_egui: bool) -> (Vec<EnteredCell>, Option<String>) {
    let (ctx, mut keys, mut sheet) = (Context::default(), Keystrokes::default(), Sheet::default());
    let empty = std::iter::repeat_n(Vec::new(), 4);
    for events in empty.clone().chain(strokes.chunks(per_frame).map(<[_]>::concat)).chain(std::iter::repeat_n(Vec::new(), 60)) {
        let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 400.0)));
        let mut raw = RawInput { screen_rect, events, ..Default::default() };
        if repaired {
            let place = match Place::of(&ctx) {
                _ if sheet.open.is_some() => Place::Entry,
                Place::Field if asks_egui => Place::Field,
                _ => Place::Cells,
            };
            keys.hand_over(&ctx, &mut raw, place);
        }
        ctx.run_ui(raw, |ui| sheet.show(ui)).textures_delta.clear();
    }
    assert!(keys.waiting.is_empty(), "nothing waits for ever");
    (sheet.cells.into_iter().collect(), sheet.open.map(|(text, _)| text))
}

#[test]
fn a_click_after_a_typed_cell_commit_does_not_discard_the_value() {
    let pos = egui::pos2(150.0, 250.0);
    let button = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let mut strokes = typed("12\n", false);
    strokes.push(vec![Event::PointerMoved(pos), button(true), button(false)]);
    assert_eq!(entered(&strokes, 100, true, false), (vec![((0, 0), "12".to_owned())], None));
}

#[test]
fn entries_in_a_sheet() {
    let pos = egui::pos2(150.0, 250.0);
    let button = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let click = vec![Event::PointerMoved(pos), button(true), button(false)];
    let cases: [EntryCase; 5] = [
        ("12\n30\n=1+2\n", &[(0, 0, "12"), (1, 0, "30"), (2, 0, "=1+2")]),
        ("1\t2\t3\n", &[(0, 0, "1"), (0, 1, "2"), (0, 2, "3")]),
        ("1>2>3\n", &[(0, 0, "1"), (0, 1, "2"), (0, 2, "3")]),
        ("12\t345\t6>78>9\n", &[(0, 0, "12"), (0, 1, "345"), (0, 2, "6"), (0, 3, "78"), (0, 4, "9")]),
        ("129<<34\n5<67\n", &[(0, 0, "134"), (1, 0, "67")]),
    ];
    for (keys, cells) in cases {
        for (clicked, text_first) in [(false, false), (false, true), (true, false), (true, true)] {
            let from = if clicked { 5 } else { 0 };
            let expected: Vec<_> = cells.iter().map(|(row, column, text)| ((row + from, column + from), (*text).to_owned())).collect();
            let mut strokes = typed(keys, text_first);
            if clicked {
                strokes.insert(0, click.clone());
            }
            for per_frame in [1, 2, 3, 5, 100] {
                for asks_egui in [false, true] {
                    let case = format!("{keys:?}, {per_frame} in a frame, text first: {text_first}, clicked: {clicked}, asks egui: {asks_egui}");
                    assert_eq!(entered(&strokes, per_frame, true, asks_egui), (expected.clone(), None), "{case}");
                }
            }
            assert_ne!(entered(&strokes, 100, false, false), (expected, None), "{keys:?}: the sheet loses keys without the repair");
        }
    }
}
