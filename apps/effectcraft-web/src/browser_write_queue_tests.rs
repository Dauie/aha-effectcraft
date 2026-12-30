use super::*;

type Files = Ledger<u8, &'static str>;

#[test]
fn a_second_request_keeps_its_intent_behind_the_current_write() {
    let mut pending = PendingRequests::default();
    pending.push("Save As");
    pending.push("Save a Copy");
    assert_eq!(pending.next(true), None);
    assert_eq!(pending.next(false), Some("Save As"));
    assert_eq!(pending.next(true), None);
    assert_eq!(pending.next(false), Some("Save a Copy"));
    assert!(pending.is_empty());
}

#[test]
fn merge_only_the_waiting_tail_and_drop_plain_saves_without_dropping_other_intents() {
    let mut pending = PendingRequests::default();
    let merge = |last: &mut (&str, bool), next: &(&str, bool)| {
        if last.0 != "Save" || next.0 != "Save" {
            return false;
        }
        last.1 |= next.1;
        true
    };
    pending.push_or_merge(("Save", false), merge);
    assert_eq!(pending.next(false), Some(("Save", false))); // in flight, not part of the merge
    pending.push_or_merge(("Save", false), merge);
    pending.push_or_merge(("Save", true), merge);
    pending.push(("Save As", false));
    pending.push_or_merge(("Save", false), merge);
    pending.push(("Copy", false));
    assert_eq!(pending.next(false), Some(("Save", true)));
    pending.retain(|(action, _)| *action != "Save");
    assert_eq!(pending.next(false), Some(("Save As", false)));
    assert_eq!(pending.next(false), Some(("Copy", false)));
    assert!(pending.is_empty());
}

#[test]
fn changed_or_unreadable_metadata_needs_overwrite_consent() {
    let last_read = FileVersion { size: 45, modified_ms: 1 };
    let reuse = HandleOrigin::Reuse(1);
    assert!(!needs_overwrite_confirmation(reuse, Some(Some(last_read)), Some(last_read)));
    assert!(needs_overwrite_confirmation(reuse, Some(Some(last_read)), Some(FileVersion { modified_ms: 2, ..last_read })));
    assert!(needs_overwrite_confirmation(reuse, Some(Some(last_read)), Some(FileVersion { size: 46, ..last_read })));
    assert!(needs_overwrite_confirmation(reuse, Some(Some(last_read)), None));
    assert!(needs_overwrite_confirmation(reuse, Some(None), Some(last_read)));
    assert!(needs_overwrite_confirmation(HandleOrigin::Picker, None, Some(last_read)));
    assert!(!needs_overwrite_confirmation(HandleOrigin::Picker, None, Some(FileVersion { size: 0, ..last_read })));
}

#[test]
fn a_save_picker_can_empty_a_known_file_but_reuse_needs_consent() {
    let mut files = Files::new();
    let original = file(&mut files, doc(1), 1, vec![], "original save");
    let old = FileVersion { size: 45, modified_ms: 1 };
    files.finish(&original, doc(1), Finish::File { handle: 1, reusable_name: Some("Project.tcraft".into()), baseline: Some(old) });
    // Chromium may empty the original after its own replace prompt. Save As gets a new handle for the same entry.
    let intent = save_as(1, DownloadBaseline::KeepLastFile);
    let picked = file(&mut files, intent, 2, vec![(1, Some(true))], "Save As");
    assert_eq!(picked.target, original.target);
    let expected = files.baseline(picked.target.as_ref());
    assert_eq!(expected, Some(Some(old)));
    let empty = FileVersion { size: 0, modified_ms: 2 };
    assert!(!needs_overwrite_confirmation(HandleOrigin::Picker, expected, Some(empty)));
    assert!(needs_overwrite_confirmation(HandleOrigin::Reuse(1), expected, Some(empty)));
    assert!(needs_overwrite_confirmation(HandleOrigin::Picker, expected, None));
    assert!(needs_overwrite_confirmation(HandleOrigin::Picker, expected, Some(FileVersion { size: 22, ..empty })));
    // A closed stream records the newly observed metadata, not the zero-byte picker version or the old baseline.
    let written = FileVersion { size: 73, modified_ms: 3 };
    files.finish(&picked, intent, Finish::File { handle: 2, reusable_name: Some("Project.tcraft".into()), baseline: Some(written) });
    assert_eq!(files.reusable(1, "Project.tcraft"), Some(2));
    let next = file(&mut files, doc(1), 2, vec![], "subsequent Save");
    let expected = files.baseline(next.target.as_ref());
    assert_eq!(expected, Some(Some(written)));
    assert!(!needs_overwrite_confirmation(HandleOrigin::Reuse(1), expected, Some(written)));
    assert!(needs_overwrite_confirmation(HandleOrigin::Reuse(1), expected, Some(FileVersion { size: 0, modified_ms: 4 })));
}

#[test]
fn failed_picker_drops_the_known_or_possible_owner_but_keeps_a_different_file() {
    let mut files = Files::new();
    let baseline = Some(FileVersion { size: 45, modified_ms: 1 });
    for (document, handle) in [(1, 1), (2, 2), (3, 3)] {
        let compared = (1..handle).map(|key| (key, Some(false))).collect();
        let linked = file(&mut files, doc(document), handle, compared, "save");
        files.finish(&linked, doc(document), Finish::File { handle, reusable_name: Some("Same.tcraft".into()), baseline });
    }
    let earlier = file(&mut files, doc(2), 2, vec![(1, Some(false)), (3, Some(false))], "earlier write");
    let compare = vec![(1, Some(true)), (2, None), (3, Some(false))];
    let mut prior = Vec::new();
    files.wait_for_possible_picker_targets(&4, &compare, &mut prior);
    assert_eq!(prior, ["earlier write"]);
    files.finish(&earlier, doc(2), Finish::File { handle: 2, reusable_name: Some("Same.tcraft".into()), baseline });
    assert_eq!(files.invalidate_picker(Intent::Copy, &4, &compare), [1, 2]);
    for key in [1, 2] {
        assert!(files.files.iter().find(|file| file.key == key).unwrap().baseline.is_none());
        assert_eq!(files.reusable(u64::from(key), "Same.tcraft"), None);
    }
    assert_eq!(files.baseline(Some(&3)), Some(baseline));
    assert_eq!(files.reusable(3, "Same.tcraft"), Some(3));
}

#[test]
fn foreign_size_or_failed_metadata_after_close_is_not_a_baseline() {
    let mut files = Files::new();
    let save = file(&mut files, doc(1), 1, vec![], "closed write");
    let ours = FileVersion { size: 45, modified_ms: 1 };
    let foreign = FileVersion { size: 12, modified_ms: 2 };
    assert_eq!(written_baseline(45, Some(ours)), Some(ours));
    assert_eq!(written_baseline(45, None), None);
    let baseline = written_baseline(45, Some(foreign));
    files.finish(&save, doc(1), Finish::File { handle: 1, reusable_name: Some("Project.tcraft".into()), baseline });
    assert_eq!(files.baseline(save.target.as_ref()), Some(None));
    assert!(needs_overwrite_confirmation(HandleOrigin::Reuse(1), files.baseline(save.target.as_ref()), Some(foreign)));
}

#[test]
fn project_save_and_open_agree_on_suffix_and_size() {
    assert_eq!(ProjectRules { suffix: "tcraft", max_bytes: None }.check("Large.tcraft", 300 << 20), Ok(()));
    let rules = ProjectRules { suffix: "fcproj", max_bytes: Some(256 << 20) };
    assert_eq!(rules.check("My cut.FCPROJ", 256 << 20), Ok(()));
    assert_eq!(rules.check("My cut.fcproj", (256 << 20) + 1), Err(Error::ProjectTooLarge(256 << 20)));
    assert_eq!(rules.check("My cut.fcproj.txt", 1), Err(Error::ProjectSuffix("fcproj")));
    assert_eq!(rules.check("My cut", 1), Err(Error::ProjectSuffix("fcproj")));
}

fn doc(document: u64) -> Intent {
    Intent::Save { document, mode: SaveMode::Save, download_baseline: DownloadBaseline::KeepLastFile }
}

fn save_as(document: u64, download_baseline: DownloadBaseline) -> Intent {
    Intent::Save { document, mode: SaveMode::SaveAs, download_baseline }
}

fn file(files: &mut Files, intent: Intent, handle: u8, compared: Compared<u8>, label: &'static str) -> Linked<u8, &'static str> {
    files.link(intent, Some((handle, compared)), label).unwrap()
}

fn stored(files: &mut Files, intent: Intent, linked: &Linked<u8, &'static str>, name: &str) -> Option<u64> {
    files.finish(linked, intent, Finish::File { handle: linked.target.unwrap(), reusable_name: Some(name.into()), baseline: None })
}

#[test]
fn export_waits_for_the_physical_file_but_never_adopts_it() {
    let mut files = Files::new();
    let original = file(&mut files, doc(1), 1, vec![], "original");
    let replacing_copy = file(&mut files, Intent::Copy, 2, vec![(1, Some(true))], "export");
    assert_eq!(replacing_copy.prior, ["original"]);
    assert_eq!(replacing_copy.target, original.target);
    assert_eq!(stored(&mut files, doc(1), &original, "X"), None);
    assert_eq!(files.reusable(1, "X"), None, "an open export could still replace it");
    assert_eq!(stored(&mut files, Intent::Copy, &replacing_copy, "X"), Some(1));
    assert_eq!(files.reusable(1, "X"), None);
    assert_eq!(files.reusable(2, "X"), None);
}

#[test]
fn failed_export_and_same_basename_in_another_folder_leave_original_intact() {
    let mut files = Files::new();
    let original = file(&mut files, doc(1), 1, vec![], "original");
    stored(&mut files, doc(1), &original, "X");
    let failed = file(&mut files, Intent::Copy, 1, vec![], "failed export");
    assert_eq!(files.finish(&failed, Intent::Copy, Finish::Failed), None);
    assert_eq!(files.reusable(1, "X"), Some(1));
    let elsewhere = file(&mut files, Intent::Copy, 2, vec![(1, Some(false))], "elsewhere");
    assert!(elsewhere.prior.is_empty());
    assert_eq!(stored(&mut files, Intent::Copy, &elsewhere, "X"), None);
    assert_eq!(files.reusable(1, "X"), Some(1));
}

#[test]
fn accepted_save_as_download_orders_later_saves_and_revokes_reuse_even_with_same_basename() {
    let mut files = Files::new();
    let original = file(&mut files, doc(1), 1, vec![], "original");
    stored(&mut files, doc(1), &original, "X");
    let slow = file(&mut files, doc(1), 1, vec![], "slow");
    let as_intent = save_as(1, DownloadBaseline::KeepLastFile);
    let download = files.link(as_intent, None, "download").unwrap();
    assert_eq!(download.prior, ["slow"]);
    let stale = file(&mut files, doc(1), 1, vec![], "stale Save");
    assert_eq!(stale.prior, ["download", "slow"]);
    stored(&mut files, doc(1), &slow, "X");
    files.finish(&download, as_intent, Finish::Download);
    assert_eq!(files.revalidate(stale.target.as_ref(), &1, 1, "X"), Err(Error::FileChanged), "the waiter must not write the stale destination");
    files.finish(&stale, doc(1), Finish::Unchanged);
    assert_eq!(files.reusable(1, "X"), None, "the next fresh Save asks");
    let export = file(&mut files, Intent::Copy, 1, vec![], "overwrite old baseline");
    assert_eq!(stored(&mut files, Intent::Copy, &export, "X"), Some(1), "the previous confirmed file is still tracked");
}

#[test]
fn a_failed_save_as_never_sends_the_next_save_back_to_the_old_file() {
    let mut files = Files::new();
    let original = file(&mut files, doc(1), 1, vec![], "original");
    stored(&mut files, doc(1), &original, "X");
    let other = file(&mut files, doc(2), 2, vec![(1, Some(false))], "other document");
    stored(&mut files, doc(2), &other, "X");
    let elsewhere = vec![(1, Some(false)), (2, Some(false))];
    let as_intent = save_as(1, DownloadBaseline::KeepLastFile);
    let failed = file(&mut files, as_intent, 3, elsewhere.clone(), "failed Save As");
    files.finish(&failed, as_intent, Finish::Failed);
    assert!(files.invalidate_picker(as_intent, &3, &elsewhere).is_empty());
    assert_eq!(files.reusable(1, "X"), None, "the waiting Save asks for a file, it does not overwrite X");
    assert_eq!(files.reusable(2, "X"), Some(2), "another document keeps its file");
    let export = file(&mut files, Intent::Copy, 1, vec![(2, Some(false))], "overwrite X");
    assert_eq!(stored(&mut files, Intent::Copy, &export, "X"), Some(1), "X is still tracked as the last confirmed file");
}

#[test]
fn a_failed_copy_leaves_the_file_of_its_document_alone() {
    let mut files = Files::new();
    let original = file(&mut files, doc(1), 1, vec![], "original");
    stored(&mut files, doc(1), &original, "X");
    let elsewhere = vec![(1, Some(false))];
    let copy = file(&mut files, Intent::Copy, 2, elsewhere.clone(), "failed copy");
    files.finish(&copy, Intent::Copy, Finish::Failed);
    assert!(files.invalidate_picker(Intent::Copy, &2, &elsewhere).is_empty());
    assert_eq!(files.reusable(1, "X"), Some(1));
}

#[test]
fn failed_download_keeps_old_handle_and_handoff_baseline_detaches_it() {
    let mut files = Files::new();
    let original = file(&mut files, doc(1), 1, vec![], "original");
    stored(&mut files, doc(1), &original, "X");
    let intent = save_as(1, DownloadBaseline::Handoff);
    let download = files.link(intent, None, "failed download").unwrap();
    assert_eq!(files.finish(&download, intent, Finish::Unchanged), None);
    assert_eq!(files.reusable(1, "X"), Some(1));
    let copy = files.link(Intent::Copy, None, "export download").unwrap();
    files.finish(&copy, Intent::Copy, Finish::Download);
    assert_eq!(files.reusable(1, "X"), Some(1));
    let download = files.link(intent, None, "accepted download").unwrap();
    files.finish(&download, intent, Finish::Download);
    let export = file(&mut files, Intent::Copy, 1, vec![], "overwrite old file");
    assert_eq!(stored(&mut files, Intent::Copy, &export, "X"), None, "the old file is not the saved baseline");
}

#[test]
fn moving_ownership_keeps_writes_to_the_original_file_ordered() {
    let mut files = Files::new();
    let original = file(&mut files, doc(1), 1, vec![], "original");
    stored(&mut files, doc(1), &original, "X");
    let slow = file(&mut files, doc(1), 1, vec![], "slow");
    let move_to_y = file(&mut files, doc(1), 2, vec![(1, Some(false))], "move to Y");
    let replaces_x = file(&mut files, doc(2), 3, vec![(1, Some(true)), (2, Some(false))], "B writes X");
    assert_eq!(move_to_y.prior, ["slow"]);
    assert_eq!(replaces_x.prior, ["slow"]);
    stored(&mut files, doc(1), &slow, "X");
    stored(&mut files, doc(1), &move_to_y, "Y");
    assert_eq!(stored(&mut files, doc(2), &replaces_x, "X"), None);
    assert_eq!(files.reusable(1, "Y"), Some(2));
    assert_eq!(files.revalidate(Some(&1), &1, 1, "X"), Err(Error::FileChanged), "a queued Save must recheck its original handle");
}

#[test]
fn mismatched_extension_keeps_identity_without_reuse() {
    let mut files = Files::new();
    let wrong_extension = file(&mut files, doc(1), 1, vec![], "write kept without reuse");
    let copy = file(&mut files, Intent::Copy, 2, vec![(1, Some(true))], "copy");
    assert_eq!(copy.prior, ["write kept without reuse"]);
    files.finish(&wrong_extension, doc(1), Finish::File { handle: 1, reusable_name: None, baseline: None });
    assert_eq!(files.reusable(1, "X"), None);
    assert_eq!(stored(&mut files, Intent::Copy, &copy, "Y"), Some(1));
}

#[test]
fn repicking_the_same_file_retains_the_working_handle_not_the_queue_key() {
    let mut files = Files::new();
    let original = file(&mut files, doc(1), 1, vec![], "original");
    stored(&mut files, doc(1), &original, "X");
    let failed = file(&mut files, doc(1), 1, vec![], "failed save");
    files.finish(&failed, doc(1), Finish::Failed);
    assert_eq!(files.reusable(1, "X"), None);
    let retry = file(&mut files, doc(1), 2, vec![(1, Some(true))], "retry using working handle");
    let queued = file(&mut files, doc(1), 1, vec![], "save with old handle");
    assert_eq!(queued.target, retry.target);
    assert_eq!(queued.prior, ["retry using working handle", "retry using working handle"]);
    files.finish(&retry, doc(1), Finish::File { handle: 2, reusable_name: Some("X".into()), baseline: None });
    assert_eq!(files.revalidate(queued.target.as_ref(), &1, 1, "X"), Err(Error::FileChanged));
    assert_eq!(files.revalidate(queued.target.as_ref(), &2, 1, "X"), Ok(()));
    assert_eq!(files.reusable(1, "X"), Some(2));
    files.finish(&queued, doc(1), Finish::Unchanged);
    assert_eq!(files.reusable(1, "X"), Some(2));
}

#[test]
fn committed_name_is_not_the_next_save_suggestion() {
    let (written, suggested, reusable) = written_names(doc(1), "Original.deckcraft".into(), "Copy.other".into());
    assert_eq!(written, "Copy.other");
    assert_eq!(suggested.as_deref(), Some("Original.deckcraft"));
    assert_eq!(reusable, None);
    let (written, suggested, reusable) = written_names(doc(1), "Original.deckcraft".into(), "Copy.DECKCRAFT".into());
    assert_eq!(written, "Copy.DECKCRAFT");
    assert_eq!(suggested, None);
    assert_eq!(reusable.as_deref(), Some("Copy.DECKCRAFT"));
}

#[test]
fn unknown_identity_cannot_enter_the_write_queue() {
    let mut files = Files::new();
    let original = file(&mut files, doc(1), 1, vec![], "original");
    stored(&mut files, doc(1), &original, "X");
    let unknown = files.link(Intent::Copy, Some((2, vec![(1, None)])), "unknown");
    assert!(matches!(unknown, Err(Error::IdentityUnknown)));
    assert_eq!(files.reusable(1, "X"), Some(1));
}
