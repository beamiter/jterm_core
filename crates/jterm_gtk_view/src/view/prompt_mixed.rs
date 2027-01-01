//! A bounded plan for one new native style run immediately before a block
//! caret. This is deliberately not a general styled-text diff.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct MixedBlock {
    pub(super) first: i32,
    pub(super) second: i32,
    pub(super) removed: i32,
}

impl MixedBlock {
    pub(super) fn plan<T>(
        old: (&[T], &[i32]),
        new: (&[T], &[i32]),
        cursors: (i32, i32),
        totals: (i32, i32),
        same: impl Fn(&T, &T) -> bool,
    ) -> Option<Self> {
        let (old_tags, old_lengths) = old;
        let (new_tags, new_lengths) = new;
        let (from, to) = cursors;
        let (old_total, new_total) = totals;
        let sum = |lengths: &[i32]| {
            lengths.iter().try_fold(
                0i32,
                |sum, &len| {
                    if len > 0 {
                        sum.checked_add(len)
                    } else {
                        None
                    }
                },
            )
        };
        if old_tags.len() != old_lengths.len()
            || new_tags.len() != new_lengths.len()
            || old_tags.len().checked_add(1)? != new_tags.len()
            || old_tags.len() < 3
            || from >= to
            || sum(old_lengths)? != old_total
            || sum(new_lengths)? != new_total
        {
            return None;
        }
        let i = old_tags.len() - 3;
        if old_lengths[..i] != new_lengths[..i]
            || !old_tags[..=i]
                .iter()
                .zip(&new_tags[..=i])
                .all(|(a, b)| same(a, b))
            || old_lengths[i + 1] != 1
            || new_lengths[i + 2] != 1
            || !same(&old_tags[i + 1], &new_tags[i + 2])
            || !same(&old_tags[i + 2], &new_tags[i + 3])
            || same(&old_tags[i], &old_tags[i + 1])
            || same(&old_tags[i + 1], &old_tags[i + 2])
            || same(&new_tags[i], &new_tags[i + 1])
            || same(&new_tags[i + 1], &new_tags[i + 2])
            || sum(&old_lengths[..=i])? != from
            || sum(&new_lengths[..i + 2])? != to
        {
            return None;
        }
        let first = new_lengths[i].checked_sub(old_lengths[i])?;
        let second = new_lengths[i + 1];
        let removed = old_lengths[i + 2].checked_sub(new_lengths[i + 3])?;
        let inserted = first.checked_add(second)?;
        if first <= 0
            || removed <= 0
            || inserted > 64
            || removed > inserted.checked_mul(2)?
            || to.checked_sub(from)? != inserted
        {
            return None;
        }
        Some(Self {
            first,
            second,
            removed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD_TAGS: [u8; 7] = [0, 1, 2, 1, 3, 4, 2];
    const NEW_TAGS: [u8; 8] = [0, 1, 2, 1, 3, 2, 4, 2];
    const OLD_LENGTHS: [i32; 7] = [4, 1, 1, 1, 2, 1, 52];
    const NEW_LENGTHS: [i32; 8] = [4, 1, 1, 1, 3, 1, 1, 49];

    #[test]
    fn actual_native_run_shape_preserves_all_unedited_styles() {
        assert_eq!(
            MixedBlock::plan(
                (&OLD_TAGS, &OLD_LENGTHS),
                (&NEW_TAGS, &NEW_LENGTHS),
                (9, 11),
                (62, 61),
                u8::eq,
            ),
            Some(MixedBlock {
                first: 1,
                second: 1,
                removed: 3,
            })
        );
    }

    #[test]
    fn bounded_scalar_counts_and_identity_are_checked() {
        use std::rc::Rc;
        let tags: Vec<_> = (0..5).map(Rc::new).collect();
        let old = [&tags[0], &tags[1], &tags[2], &tags[3]];
        let new = [&tags[0], &tags[1], &tags[4], &tags[2], &tags[3]];
        for a in 1..=8 {
            for b in 1..=8 {
                for removed in 1..=2 * (a + b) {
                    let lengths = [3, 2 + a, b, 1, 64 - removed];
                    assert_eq!(
                        MixedBlock::plan(
                            (&old, &[3, 2, 1, 64]),
                            (&new, &lengths),
                            (5, 5 + a + b),
                            (70, 70 + a + b - removed),
                            |x, y| Rc::ptr_eq(x, y),
                        ),
                        Some(MixedBlock {
                            first: a,
                            second: b,
                            removed,
                        })
                    );
                }
            }
        }
        // An equal style value is not enough: the reused GTK tag must be
        // the same owned object.
        let unrelated = Rc::new(1);
        let wrong = [&tags[0], &unrelated, &tags[4], &tags[2], &tags[3]];
        assert_eq!(
            MixedBlock::plan(
                (&old, &[3, 2, 1, 64]),
                (&wrong, &[3, 3, 1, 1, 61]),
                (5, 7),
                (70, 69),
                |x, y| Rc::ptr_eq(x, y),
            ),
            None
        );
    }

    #[test]
    fn rejects_changed_retained_identity_and_invalid_boundaries() {
        let plan = |tags: &[u8], lengths: &[i32], cursors, totals| {
            MixedBlock::plan(
                (&OLD_TAGS, &OLD_LENGTHS),
                (tags, lengths),
                cursors,
                totals,
                u8::eq,
            )
        };
        for index in [0, 1, 2, 3, 4, 6, 7] {
            let mut tags = NEW_TAGS;
            tags[index] = 99;
            assert_eq!(plan(&tags, &NEW_LENGTHS, (9, 11), (62, 61)), None);
        }
        for tag in [3, 4] {
            let mut tags = NEW_TAGS;
            tags[5] = tag;
            assert_eq!(plan(&tags, &NEW_LENGTHS, (9, 11), (62, 61)), None);
        }
        for index in 0..NEW_LENGTHS.len() {
            let mut lengths = NEW_LENGTHS;
            lengths[index] = 0;
            assert_eq!(plan(&NEW_TAGS, &lengths, (9, 11), (62, 61)), None);
        }
        for cursors in [(8, 11), (9, 10), (11, 9), (9, 9)] {
            assert_eq!(plan(&NEW_TAGS, &NEW_LENGTHS, cursors, (62, 61)), None);
        }
        assert_eq!(plan(&NEW_TAGS, &NEW_LENGTHS, (9, 11), (62, 60)), None);
        assert_eq!(plan(&NEW_TAGS[..7], &NEW_LENGTHS, (9, 11), (62, 61)), None);
        let mut lengths = NEW_LENGTHS;
        lengths[4] = i32::MAX;
        assert_eq!(plan(&NEW_TAGS, &lengths, (9, 11), (62, 61)), None);
    }
}
