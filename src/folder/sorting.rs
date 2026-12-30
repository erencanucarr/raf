use std::cmp::Ordering;

use crate::folder::entry::Entry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    #[default]
    Name,
    Size,
    Modified,
    Type,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    #[default]
    Ascending,
    Descending,
}

impl SortKey {
    pub fn from_name(name: &str) -> Self {
        match name {
            "size" => Self::Size,
            "modified" => Self::Modified,
            "type" => Self::Type,
            _ => Self::Name,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Size => "size",
            Self::Modified => "modified",
            Self::Type => "type",
        }
    }
}

impl SortOrder {
    pub fn from_name(name: &str) -> Self {
        match name {
            "descending" => Self::Descending,
            _ => Self::Ascending,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Ascending => "ascending",
            Self::Descending => "descending",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortSpec {
    pub key: SortKey,
    pub order: SortOrder,
    pub folders_first: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            order: SortOrder::Ascending,
            folders_first: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangedRange {
    pub position: usize,
    pub removed: usize,
    pub added: usize,
}

fn digit_run(bytes: &[u8], start: usize) -> usize {
    bytes[start..]
        .iter()
        .position(|byte| !byte.is_ascii_digit())
        .map_or(bytes.len(), |length| start + length)
}

fn strip_leading_zeros(digits: &[u8]) -> &[u8] {
    let zeros = digits.iter().take_while(|byte| **byte == b'0').count();
    &digits[zeros.min(digits.len().saturating_sub(1))..]
}

pub fn natural_cmp(left: &str, right: &str) -> Ordering {
    let a = left.as_bytes();
    let b = right.as_bytes();
    let mut i = 0;
    let mut j = 0;
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let a_end = digit_run(a, i);
            let b_end = digit_run(b, j);
            let a_number = strip_leading_zeros(&a[i..a_end]);
            let b_number = strip_leading_zeros(&b[j..b_end]);
            let by_value = a_number
                .len()
                .cmp(&b_number.len())
                .then_with(|| a_number.cmp(b_number));
            if by_value != Ordering::Equal {
                return by_value;
            }
            i = a_end;
            j = b_end;
        } else {
            if a[i] != b[j] {
                return a[i].cmp(&b[j]);
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j)).then_with(|| a.cmp(b))
}

fn compare_by_name(a: &Entry, b: &Entry) -> Ordering {
    natural_cmp(a.sort_key(), b.sort_key()).then_with(|| a.file_name().cmp(b.file_name()))
}

#[inline]
pub fn compare_entries(a: &Entry, b: &Entry, spec: SortSpec) -> Ordering {
    if spec.folders_first && a.is_directory() != b.is_directory() {
        return b.is_directory().cmp(&a.is_directory());
    }
    let by_key = match spec.key {
        SortKey::Name => Ordering::Equal,
        SortKey::Size => a.size().cmp(&b.size()),
        SortKey::Modified => a.modified().cmp(&b.modified()),
        SortKey::Type => a
            .content_type()
            .description
            .cmp(&b.content_type().description),
    };
    let ordered = by_key.then_with(|| compare_by_name(a, b));
    match spec.order {
        SortOrder::Ascending => ordered,
        SortOrder::Descending => ordered.reverse(),
    }
}

pub fn insertion_index<T>(sorted: &[T], item: &T, compare: impl Fn(&T, &T) -> Ordering) -> usize {
    sorted.partition_point(|existing| compare(existing, item) != Ordering::Greater)
}

pub fn merge_sorted<T>(
    sorted: &mut Vec<T>,
    mut incoming: Vec<T>,
    compare: impl Fn(&T, &T) -> Ordering,
) -> Option<ChangedRange> {
    incoming.sort_by(&compare);
    let first = incoming.first()?;
    let last = incoming.last()?;
    let start = insertion_index(sorted, first, &compare);
    let end = insertion_index(sorted, last, &compare);
    let added = incoming.len();
    let tail = sorted.split_off(end);
    let displaced = sorted.split_off(start);
    let removed = displaced.len();
    sorted.reserve(removed + added + tail.len());

    let mut displaced = displaced.into_iter().peekable();
    let mut incoming = incoming.into_iter().peekable();
    loop {
        let take_displaced = match (displaced.peek(), incoming.peek()) {
            (Some(old), Some(new)) => compare(old, new) != Ordering::Greater,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        let next = if take_displaced {
            displaced.next()
        } else {
            incoming.next()
        };
        sorted.extend(next);
    }
    sorted.extend(tail);

    Some(ChangedRange {
        position: start,
        removed,
        added: removed + added,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder::entry::{EntryKind, sample};

    fn names(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| entry.display_name().into_owned())
            .collect()
    }

    fn sorted_names(mut entries: Vec<Entry>, spec: SortSpec) -> Vec<String> {
        entries.sort_by(|a, b| compare_entries(a, b, spec));
        names(&entries)
    }

    #[test]
    fn natural_order_compares_digit_runs_by_value() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("file10", "file2"), Ordering::Greater);
        assert_eq!(natural_cmp("a100b", "a99c"), Ordering::Greater);
        assert_eq!(natural_cmp("abc", "abd"), Ordering::Less);
        assert_eq!(natural_cmp("abc", "abc"), Ordering::Equal);
        assert_eq!(natural_cmp("ab", "abc"), Ordering::Less);
    }

    #[test]
    fn natural_order_is_total_for_leading_zeros() {
        assert_eq!(natural_cmp("a1", "a01"), Ordering::Greater);
        assert_eq!(natural_cmp("a01", "a1"), Ordering::Less);
        assert_eq!(natural_cmp("a0", "a00"), Ordering::Less);
        assert_eq!(natural_cmp("a007x", "a7y"), Ordering::Less);
    }

    #[test]
    fn natural_order_handles_huge_numbers() {
        let small = "f99999999999999999999999999999999999998";
        let large = "f99999999999999999999999999999999999999";
        assert_eq!(natural_cmp(small, large), Ordering::Less);
    }

    #[test]
    fn name_sort_is_case_insensitive_with_folders_first() {
        let entries = vec![
            sample("zeta.txt", EntryKind::File, 1, 1),
            sample("Alpha.txt", EntryKind::File, 1, 1),
            sample("music", EntryKind::Directory, 0, 1),
            sample("beta.txt", EntryKind::File, 1, 1),
            sample("Docs", EntryKind::Directory, 0, 1),
        ];
        assert_eq!(
            sorted_names(entries, SortSpec::default()),
            ["Docs", "music", "Alpha.txt", "beta.txt", "zeta.txt"]
        );
    }

    #[test]
    fn descending_keeps_folders_first() {
        let entries = vec![
            sample("a", EntryKind::File, 1, 1),
            sample("b", EntryKind::Directory, 0, 1),
            sample("c", EntryKind::File, 1, 1),
            sample("d", EntryKind::Directory, 0, 1),
        ];
        let spec = SortSpec {
            order: SortOrder::Descending,
            ..SortSpec::default()
        };
        assert_eq!(sorted_names(entries, spec), ["d", "b", "c", "a"]);
    }

    #[test]
    fn folders_mix_with_files_when_not_first() {
        let entries = vec![
            sample("b", EntryKind::Directory, 0, 1),
            sample("a", EntryKind::File, 1, 1),
        ];
        let spec = SortSpec {
            folders_first: false,
            ..SortSpec::default()
        };
        assert_eq!(sorted_names(entries, spec), ["a", "b"]);
    }

    #[test]
    fn size_and_modified_sort_fall_back_to_name() {
        let entries = vec![
            sample("b", EntryKind::File, 5, 30),
            sample("a", EntryKind::File, 5, 10),
            sample("c", EntryKind::File, 1, 20),
        ];
        let by_size = SortSpec {
            key: SortKey::Size,
            ..SortSpec::default()
        };
        assert_eq!(sorted_names(entries.clone(), by_size), ["c", "a", "b"]);
        let by_modified = SortSpec {
            key: SortKey::Modified,
            order: SortOrder::Descending,
            ..SortSpec::default()
        };
        assert_eq!(sorted_names(entries, by_modified), ["b", "c", "a"]);
    }

    #[test]
    fn names_differing_only_by_case_have_a_stable_order() {
        let upper = sample("README", EntryKind::File, 0, 0);
        let lower = sample("readme", EntryKind::File, 0, 0);
        let spec = SortSpec::default();
        assert_ne!(compare_entries(&upper, &lower, spec), Ordering::Equal);
        assert_eq!(
            compare_entries(&upper, &lower, spec),
            compare_entries(&lower, &upper, spec).reverse()
        );
    }

    #[test]
    fn merge_into_empty_reports_everything_added() {
        let mut sorted = Vec::new();
        let range = merge_sorted(&mut sorted, vec![3, 1, 2], i32::cmp);
        assert_eq!(sorted, [1, 2, 3]);
        assert_eq!(
            range,
            Some(ChangedRange {
                position: 0,
                removed: 0,
                added: 3
            })
        );
    }

    #[test]
    fn merge_reports_only_the_affected_span() {
        let mut sorted = vec![10, 20, 30, 40, 50];
        let range = merge_sorted(&mut sorted, vec![35, 25], i32::cmp);
        assert_eq!(sorted, [10, 20, 25, 30, 35, 40, 50]);
        assert_eq!(
            range,
            Some(ChangedRange {
                position: 2,
                removed: 1,
                added: 3
            })
        );
    }

    #[test]
    fn merge_appends_after_the_tail() {
        let mut sorted = vec![1, 2, 3];
        let range = merge_sorted(&mut sorted, vec![5, 4], i32::cmp);
        assert_eq!(sorted, [1, 2, 3, 4, 5]);
        assert_eq!(
            range,
            Some(ChangedRange {
                position: 3,
                removed: 0,
                added: 2
            })
        );
    }

    #[test]
    fn merge_of_nothing_changes_nothing() {
        let mut sorted = vec![1, 2, 3];
        assert_eq!(merge_sorted(&mut sorted, Vec::new(), i32::cmp), None);
        assert_eq!(sorted, [1, 2, 3]);
    }

    #[test]
    fn merge_matches_a_full_sort() {
        let mut sorted: Vec<u32> = Vec::new();
        let mut everything = Vec::new();
        let mut seed = 12345u32;
        for _ in 0..40 {
            let mut batch = Vec::new();
            for _ in 0..37 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                batch.push(seed >> 20);
            }
            everything.extend(batch.iter().copied());
            let before = sorted.clone();
            let range = merge_sorted(&mut sorted, batch, u32::cmp).unwrap();
            assert_eq!(before[..range.position], sorted[..range.position]);
            let old_tail = &before[range.position + range.removed..];
            let new_tail = &sorted[range.position + range.added..];
            assert_eq!(old_tail, new_tail);
        }
        everything.sort();
        assert_eq!(sorted, everything);
    }

    #[test]
    fn insertion_index_goes_after_equal_items() {
        assert_eq!(insertion_index(&[1, 2, 2, 3], &2, i32::cmp), 3);
        assert_eq!(insertion_index(&[1, 2, 3], &0, i32::cmp), 0);
        assert_eq!(insertion_index::<i32>(&[], &7, i32::cmp), 0);
    }
}
