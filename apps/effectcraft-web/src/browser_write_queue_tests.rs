use super::*;

type Files = Ledger<u8, &'static str>;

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
    files.finish(linked, intent, Finish::File { handle: linked.target.unwrap(), reusable_name: Some(name.into()) })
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
    files.finish(&wrong_extension, doc(1), Finish::File { handle: 1, reusable_name: None });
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
    files.finish(&retry, doc(1), Finish::File { handle: 2, reusable_name: Some("X".into()) });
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
