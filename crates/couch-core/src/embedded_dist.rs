include!(concat!(env!("OUT_DIR"), "/embedded_dist.rs"));

pub fn has_embedded_dist() -> bool {
    !EMBEDDED_DIST.is_empty()
}

pub fn get_embedded_asset(rel_path: &str) -> Option<&'static [u8]> {
    let index = EMBEDDED_DIST
        .binary_search_by_key(&rel_path, |&(name, _)| name)
        .ok()?;
    Some(EMBEDDED_DIST[index].1)
}
