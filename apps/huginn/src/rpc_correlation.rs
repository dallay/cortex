pub(crate) fn correlate(
    pending: &[(u64, String)],
    undelivered: &[String],
) -> Option<Vec<(u64, bool)>> {
    let delivered_count = pending.len().checked_sub(undelivered.len())?;
    if !pending[delivered_count..]
        .iter()
        .map(|(_, text)| text)
        .eq(undelivered.iter())
    {
        return None;
    }
    Some(
        pending
            .iter()
            .enumerate()
            .map(|(index, (id, _))| (*id, index < delivered_count))
            .collect(),
    )
}
