//! VIKit P5a.3, first step: a census of the render targets, depth textures
//! and textures with unordered access that the title placed in its own
//! memory, by how much of that memory they share.
//!
//! On the console a title places such textures in memory it manages itself,
//! and two passes that never run together can put theirs at the same bytes:
//! one allocation, several textures over a frame. The host gives each title
//! texture a committed texture of its own, so every target the title shares
//! memory between costs its whole size again on the card. This census says
//! how many bytes that is (title memory shared, and the share of the host
//! copies' bytes it stands for) before any host memory is aliased, so the
//! aliasing step is chosen by what a run measures, not guessed.
//!
//! `VIKIT_RT_CENSUS=0`: not taken. Read only: it changes nothing it counts.

/// One title texture the host writes: where its title memory begins, how
/// many bytes of title memory it spans, the bytes its host copy takes (0
/// with none made yet) and those of its twin (a host-only second texture of
/// a depth texture shaders write, part of `host`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) start: u64,
    pub(crate) len: u64,
    pub(crate) host: u64,
    pub(crate) twin: u64,
}

/// What [`census`] finds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Census {
    /// Title textures the host writes, and of them those with a host copy.
    pub(crate) targets: u64,
    pub(crate) hosted: u64,
    /// Bytes of title memory they span, counted per texture and once.
    pub(crate) title_sum: u64,
    pub(crate) title_union: u64,
    /// Bytes of their host copies (twins included), and of the twins alone.
    pub(crate) host_sum: u64,
    pub(crate) twin_sum: u64,
    /// Groups of two or more textures whose title memory overlaps (a chain
    /// of overlaps is one group), the textures in them, and the most in one.
    pub(crate) groups: u64,
    pub(crate) grouped: u64,
    pub(crate) largest: u64,
    /// The host bytes of the textures in those groups, and of those the
    /// share the title's own sharing stands for: per group, its host bytes
    /// times the part of its title bytes that lie under another texture's.
    /// What aliasing the host copies as the title aliases its memory could
    /// give back, at most (twins excluded: the console has none to share).
    pub(crate) grouped_host: u64,
    pub(crate) aliasable_host: u64,
}

/// The census of `spans`, in any order. Spans of no length are counted as
/// targets but overlap nothing.
pub(crate) fn census(spans: &mut [Span]) -> Census {
    let mut c = Census::default();
    spans.sort_unstable_by_key(|s| (s.start, s.len));
    // A group being gathered: its end, members, title bytes per texture and
    // host bytes (twins left out).
    struct Group {
        start: u64,
        end: u64,
        members: u64,
        title: u64,
        host: u64,
    }
    let close = |g: &Group, c: &mut Census| {
        let union = g.end - g.start;
        c.title_union += union;
        if g.members < 2 {
            return;
        }
        c.groups += 1;
        c.grouped += g.members;
        c.largest = c.largest.max(g.members);
        c.grouped_host += g.host;
        // The host bytes in proportion to the title bytes shared.
        let shared = g.title.saturating_sub(union);
        c.aliasable_host += ((g.host as u128 * shared as u128) / g.title.max(1) as u128) as u64;
    };
    let mut open: Option<Group> = None;
    for s in spans.iter() {
        c.targets += 1;
        c.hosted += u64::from(s.host > 0);
        c.host_sum += s.host;
        c.twin_sum += s.twin;
        if s.len == 0 {
            continue;
        }
        c.title_sum += s.len;
        let end = s.start.saturating_add(s.len);
        let own = s.host.saturating_sub(s.twin);
        match open.as_mut() {
            Some(g) if s.start < g.end => {
                g.end = g.end.max(end);
                g.members += 1;
                g.title += s.len;
                g.host += own;
            }
            _ => {
                if let Some(g) = open.take() {
                    close(&g, &mut c);
                }
                open = Some(Group { start: s.start, end, members: 1, title: s.len, host: own });
            }
        }
    }
    if let Some(g) = open.take() {
        close(&g, &mut c);
    }
    c
}

/// Whether the census is taken (`VIKIT_RT_CENSUS=0`: not).
#[cfg(windows)]
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VIKIT_RT_CENSUS").is_none_or(|v| v != "0"))
}

/// The census line for the log, every five seconds with the texture
/// queue's room.
#[cfg(windows)]
pub(crate) fn line() {
    if !on() {
        return;
    }
    let mut spans = crate::resource::target_spans();
    let c = census(&mut spans);
    if c.targets == 0 {
        return;
    }
    const MB: u64 = 1 << 20;
    tracing::info!(
        "vikit rt census (VIKIT_RT_CENSUS=0: none): {} title textures the host writes, {} with a host copy; title memory \
         {} MB counted per texture, {} MB counted once; host copies {} MB ({} MB of them twins); {} groups sharing title \
         memory ({} textures, at most {} in one) whose host copies take {} MB, of which aliasing as the title does could \
         give back about {} MB",
        c.targets,
        c.hosted,
        c.title_sum / MB,
        c.title_union / MB,
        c.host_sum / MB,
        c.twin_sum / MB,
        c.groups,
        c.grouped,
        c.largest,
        c.grouped_host / MB,
        c.aliasable_host / MB
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;

    fn span(start: u64, len: u64, host: u64) -> Span {
        Span { start, len, host, twin: 0 }
    }

    #[test]
    fn apart_textures_share_nothing() {
        let mut s = [span(0, 8 * MB, 8 * MB), span(8 * MB, 4 * MB, 4 * MB), span(100 * MB, MB, 0)];
        let c = census(&mut s);
        assert_eq!((c.targets, c.hosted), (3, 2));
        assert_eq!((c.title_sum, c.title_union), (13 * MB, 13 * MB));
        assert_eq!((c.groups, c.grouped, c.aliasable_host), (0, 0, 0));
        assert_eq!(c.host_sum, 12 * MB);
    }

    #[test]
    fn textures_at_the_same_bytes_are_one_group() {
        // Three passes' targets at one 16 MB allocation, in any order.
        let mut s = [span(64 * MB, 16 * MB, 16 * MB), span(64 * MB, 16 * MB, 16 * MB), span(64 * MB, 8 * MB, 8 * MB)];
        let c = census(&mut s);
        assert_eq!((c.groups, c.grouped, c.largest), (1, 3, 3));
        assert_eq!((c.title_sum, c.title_union), (40 * MB, 16 * MB));
        assert_eq!(c.grouped_host, 40 * MB);
        // 24 of the 40 title bytes lie under another's: 24 of the 40 host MB.
        assert_eq!(c.aliasable_host, 24 * MB);
    }

    #[test]
    fn a_chain_of_overlaps_is_one_group() {
        let mut s = [span(0, 10 * MB, 10 * MB), span(5 * MB, 10 * MB, 10 * MB), span(14 * MB, 2 * MB, 2 * MB)];
        let c = census(&mut s);
        assert_eq!((c.groups, c.grouped, c.largest), (1, 3, 3));
        assert_eq!(c.title_union, 16 * MB);
        assert_eq!(c.aliasable_host, (22 * MB) * (6 * MB) / (22 * MB));
    }

    #[test]
    fn twins_count_but_are_not_aliasable() {
        let mut s = [
            Span { start: 0, len: 8 * MB, host: 16 * MB, twin: 8 * MB },
            Span { start: 0, len: 8 * MB, host: 8 * MB, twin: 0 },
        ];
        let c = census(&mut s);
        assert_eq!((c.host_sum, c.twin_sum), (24 * MB, 8 * MB));
        assert_eq!(c.grouped_host, 16 * MB);
        assert_eq!(c.aliasable_host, 8 * MB);
    }

    #[test]
    fn empty_spans_and_no_spans() {
        assert_eq!(census(&mut []), Census::default());
        let mut s = [span(0, 0, MB), span(0, 0, MB)];
        let c = census(&mut s);
        assert_eq!((c.targets, c.groups, c.title_union), (2, 0, 0));
    }
}
