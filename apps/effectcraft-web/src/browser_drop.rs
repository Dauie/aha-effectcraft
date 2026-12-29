//! Shared Parallax/Cutline browser drop transaction. The UI owns the batch until consent:
//! holding or dropping it has no effect on the file table. Publish companion media only after
//! the engine actually opens the project, not when a prompt merely accepts the request.

pub enum Batch<T> {
    Media(Vec<T>),
    Open { project: T, media: Vec<T> },
}

pub fn split<T>(files: Vec<T>, is_project: impl Fn(&T) -> bool) -> Result<Batch<T>, &'static str> {
    let mut project = None;
    let mut media = Vec::new();
    for file in files {
        if is_project(&file) {
            if project.replace(file).is_some() {
                return Err("Drop one project at a time; you can include its media with it.");
            }
        } else {
            media.push(file);
        }
    }
    Ok(match project {
        Some(project) => Batch::Open { project, media },
        None => Batch::Media(media),
    })
}

pub trait Intake {
    type Bytes;
    type Media;
    type Opened;
    type Error;

    fn occupied(&self, path: &str) -> bool;
    fn stage(&mut self, path: &str, bytes: &Self::Bytes);
    fn open(&mut self, path: &str) -> Result<Self::Opened, Self::Error>;
    fn discard_stage(&mut self, path: &str);
    fn opened(&mut self, path: &str, bytes: &Self::Bytes, media: Vec<Self::Media>);
}

/// Allocate the path *after* the consent flow (including saving the outgoing project).
/// The temporary path is visible to the synchronous engine Open, but never persisted until success.
pub fn open<I: Intake>(intake: &mut I, dir: &str, name: &str, bytes: &I::Bytes, media: Vec<I::Media>) -> Result<I::Opened, I::Error> {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let (stem, ext) = name.rfind('.').map_or((name, ""), |dot| name.split_at(dot));
    let mut path = format!("{dir}/{name}");
    let mut n = 2;
    while intake.occupied(&path) {
        path = format!("{dir}/{stem} ({n}){ext}");
        n += 1;
    }
    intake.stage(&path, bytes);
    match intake.open(&path) {
        Ok(result) => {
            intake.opened(&path, bytes, media);
            Ok(result)
        }
        Err(error) => {
            intake.discard_stage(&path);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Fake {
        files: BTreeMap<String, u8>,
        durable: BTreeMap<String, u8>,
        media: Vec<u8>,
        active: Option<u8>,
    }

    impl Intake for Fake {
        type Bytes = u8;
        type Media = u8;
        type Opened = ();
        type Error = &'static str;
        fn occupied(&self, path: &str) -> bool {
            self.files.contains_key(path)
        }
        fn stage(&mut self, path: &str, bytes: &u8) {
            self.files.insert(path.into(), *bytes);
        }
        fn open(&mut self, path: &str) -> Result<(), &'static str> {
            let b = self.files[path];
            assert!(!self.durable.contains_key(path));
            if b == 0 {
                return Err("corrupt project");
            }
            self.active = Some(b);
            Ok(())
        }
        fn discard_stage(&mut self, path: &str) {
            self.files.remove(path);
        }
        fn opened(&mut self, path: &str, bytes: &u8, media: Vec<u8>) {
            assert_eq!(self.active, Some(*bytes));
            self.durable.insert(path.into(), *bytes);
            self.media.extend(media);
        }
    }

    #[test]
    fn a_pending_batch_does_not_touch_the_baseline_or_media() {
        let mut app = Fake::default();
        app.files.insert("/same.project".into(), 1);
        let batch = split(vec![2, 3], |n| *n == 2).unwrap();
        assert!(matches!(batch, Batch::Open { project: 2, ref media } if media == &[3]));
        drop(batch);
        assert_eq!(app.files, BTreeMap::from([("/same.project".into(), 1)]));
        assert!(app.media.is_empty());
    }

    #[test]
    fn save_then_open_keeps_both_same_named_projects_and_imports_into_the_new_one() {
        let mut app = Fake::default();
        app.files.insert("/same.project".into(), 3); // Save just wrote the outgoing edits.
        app.files.insert("/same (2).project".into(), 4);
        open(&mut app, "", "same.project", &2, vec![5]).unwrap();
        assert_eq!(app.files["/same.project"], 3);
        assert_eq!(app.files["/same (2).project"], 4);
        assert_eq!(app.durable["/same (3).project"], 2);
        assert_eq!(app.media, [5]);
    }

    #[test]
    fn failed_open_removes_only_the_stage_and_never_imports_media() {
        let mut app = Fake::default();
        app.files.insert("/projects/same.project".into(), 1);
        app.active = Some(1);
        assert_eq!(open(&mut app, "/projects", "same.project", &0, vec![5]), Err("corrupt project"));
        assert_eq!(app.files, BTreeMap::from([("/projects/same.project".into(), 1)]));
        assert_eq!(app.active, Some(1));
        assert!(app.durable.is_empty() && app.media.is_empty());
    }

    #[test]
    fn multiple_projects_cannot_claim_the_same_companion_files() {
        assert!(split(vec![2, 3, 4], |n| n % 2 == 0).is_err());
    }
}
