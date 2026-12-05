use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

type Adapter = [u32; 2];

pub(super) struct Candidate<'a> {
    pub device: &'a str,
    pub interface: &'a str,
    pub adapter: Adapter,
    pub source: u32,
    pub active: bool,
    pub index: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SelectionError {
    IdentityConflict,
    AdapterConflict,
    ActivePathOutOfOrder,
    DuplicateSource,
    MissingDevice,
    MissingMirrorSource,
    NoFreeSource,
    InvalidGroup,
    Empty,
}

impl fmt::Display for SelectionError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::IdentityConflict => "a display identity and monitor interface do not match uniquely",
            Self::AdapterConflict => "the same monitor interface reports more than one adapter",
            Self::ActivePathOutOfOrder => "an active path followed another path for the same monitor",
            Self::DuplicateSource => "duplicate CCD source for the same monitor",
            Self::MissingDevice => "the selected monitor has no available CCD path",
            Self::MissingMirrorSource => "one mirrored monitor cannot share the group's CCD source",
            Self::NoFreeSource => "an adapter has no unused CCD source for the requested group",
            Self::InvalidGroup => "invalid CCD clone group index",
            Self::Empty => "no CCD paths selected",
        })
    }
}

impl std::error::Error for SelectionError {}

struct Monitor<'a> {
    interface: &'a str,
    adapter: Adapter,
    sources: BTreeMap<u32, usize>,
}

pub(super) struct Choice {
    pub index: usize,
    group: u16,
}

impl Choice {
    pub(super) fn mode_words(&self) -> (u32, u32) {
        // SourceModeInfoIdx and cloneGroupId occupy the upper and lower halves.
        (0xffff_0000 | u32::from(self.group), u32::MAX)
    }
}

fn collect_monitors<'a>(
    candidates: &[Candidate<'a>],
) -> Result<BTreeMap<&'a str, Monitor<'a>>, SelectionError> {
    let mut devices = BTreeMap::<&str, Monitor<'_>>::new();
    let mut interfaces = BTreeMap::<&str, &str>::new();
    for path in candidates {
        let device = interfaces.entry(path.interface).or_insert(path.device);
        if *device != path.device {
            return Err(SelectionError::IdentityConflict);
        }
        let monitor = devices.entry(path.device).or_insert_with(|| Monitor {
            interface: path.interface,
            adapter: path.adapter,
            sources: BTreeMap::new(),
        });
        if monitor.interface != path.interface {
            return Err(SelectionError::IdentityConflict);
        }
        if monitor.adapter != path.adapter {
            return Err(SelectionError::AdapterConflict);
        }
        if path.active && !monitor.sources.is_empty() {
            return Err(SelectionError::ActivePathOutOfOrder);
        }
        if monitor.sources.insert(path.source, path.index).is_some() {
            return Err(SelectionError::DuplicateSource);
        }
    }

    Ok(devices)
}

// With QDC_VIRTUAL_MODE_AWARE the source-mode index occupies the upper word.
pub(super) fn source_mode_available(word: u32, is_source: impl FnOnce(usize) -> bool) -> bool {
    let index = (word >> 16) as u16;
    index != u16::MAX && is_source(usize::from(index))
}

// A missing or inconsistent inventory gives no reliable reason to block DXGI.
pub(super) fn allow_encoder_probing(
    candidates: &[Candidate<'_>],
    has_source_mode: impl Fn(usize) -> bool,
) -> bool {
    candidates.is_empty()
        || candidates.iter().any(|path| path.active && has_source_mode(path.index))
        || collect_monitors(candidates).is_err()
}

pub(super) fn select(
    groups: &[Vec<&str>],
    candidates: &[Candidate<'_>],
) -> Result<Vec<Choice>, SelectionError> {
    let devices = collect_monitors(candidates)?;
    let mut consumed = BTreeSet::new();
    let mut paths = Vec::new();
    for (group, devices_in_group) in groups.iter().enumerate() {
        let group = u16::try_from(group).map_err(|_| SelectionError::InvalidGroup)?;
        if group == u16::MAX {
            return Err(SelectionError::InvalidGroup);
        }
        let mut sources_in_group = BTreeMap::new();
        for device in devices_in_group {
            let monitor = devices.get(device).ok_or(SelectionError::MissingDevice)?;
            let adapter = monitor.adapter;
            let index = if let Some(source) = sources_in_group.get(&adapter) {
                *monitor.sources.get(source).ok_or(SelectionError::MissingMirrorSource)?
            } else {
                let (&source, &index) = monitor.sources.iter()
                    .filter(|(source, _)| !consumed.contains(&(adapter, **source)))
                    .min_by_key(|(_, index)| *index)
                    .ok_or(SelectionError::NoFreeSource)?;
                consumed.insert((adapter, source));
                sources_in_group.insert(adapter, source);
                index
            };
            paths.push(Choice { index, group });
        }
    }
    if paths.is_empty() {
        return Err(SelectionError::Empty);
    }
    Ok(paths)
}
