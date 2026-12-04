//! The `-<hash>` suffix a project sample's file name carries (`<stem>-<hash>.<ext>`), so the
//! app and a plugin show the same name for it.

#[cfg(test)]
mod tests;

/// `stem` as (name, hash) when it ends in `-<hex>` of 8, 16, 32 or 64 lower-case hex digits,
/// the lengths the project's sample store names a file with.
pub fn split_trailing_hash(stem: &str) -> Option<(&str, &str)> {
    let (head, hash) = stem.rsplit_once('-')?;
    (!head.is_empty()
        && [8, 16, 32, 64].contains(&hash.len())
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    .then_some((head, hash))
}

/// `stem` without its trailing `-<hash>`, for showing a name.
pub fn sample_stem_without_hash(stem: &str) -> &str {
    split_trailing_hash(stem).map_or(stem, |(head, _)| head)
}
