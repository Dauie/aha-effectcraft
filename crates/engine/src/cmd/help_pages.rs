//! Help pages in this program's own source repository, at the commit the program was built from.
//! The web build passes that commit; a build without it has no address, because a link to a moving
//! branch can show the page of another version.

/// The commit this build was made from, when the build passed it.
pub(crate) const BUILT_FROM: Option<&str> = option_env!("APP_SOURCE_COMMIT");

/// The address of `page` (a file path in `repository`) at `commit`, or `None` when the commit is
/// not a full one or the path could leave the repository.
pub(crate) fn address(repository: &str, page: &str, commit: Option<&str>) -> Option<String> {
    let commit = commit.filter(|id| id.len() == 40 && id.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))?;
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'-' | b'_');
    let stays = page.split('/').all(|part| !part.is_empty() && part != "." && part != "..");
    (stays && page.bytes().all(plain)).then(|| format!("{repository}/blob/{commit}/{page}"))
}

#[cfg(test)]
mod tests {
    use super::address;

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn a_page_opens_at_the_commit_of_the_build() {
        let found = address("https://example.test/app", "docs/effects.md", Some(COMMIT));
        assert_eq!(found.as_deref(), Some("https://example.test/app/blob/0123456789abcdef0123456789abcdef01234567/docs/effects.md"));
    }

    #[test]
    fn no_address_without_an_exact_commit_or_with_a_path_that_leaves_the_repository() {
        for commit in [None, Some(""), Some("main"), Some("0123456"), Some("0123456789ABCDEF0123456789ABCDEF01234567")] {
            assert_eq!(address("https://example.test/app", "docs/effects.md", commit), None);
        }
        for page in ["", "/docs/effects.md", "docs/../../other", "docs//effects.md", "docs/a b.md", "docs/a.md?x", "docs/a.md#x"] {
            assert_eq!(address("https://example.test/app", page, Some(COMMIT)), None, "{page}");
        }
    }
}
