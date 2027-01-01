//! Bounded plans for adding or erasing one native style run immediately
//! before a block caret. This is deliberately not a general styled-text diff.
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

/// The inverse case: erase the entire final typed run, leaving the
/// previous typed run, one-character block, and replenished tail intact.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct MixedBlockErase {
    pub(super) removed: i32,
    pub(super) added: i32,
}

impl MixedBlockErase {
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
            || new_tags.len().checked_add(1)? != old_tags.len()
            || new_tags.len() < 3
            || from <= to
            || sum(old_lengths)? != old_total
            || sum(new_lengths)? != new_total
        {
            return None;
        }
        let i = new_tags.len() - 3;
        if old_lengths[..=i] != new_lengths[..=i]
            || !old_tags[..=i]
                .iter()
                .zip(&new_tags[..=i])
                .all(|(a, b)| same(a, b))
            || old_lengths[i + 2] != 1
            || new_lengths[i + 1] != 1
            || !same(&old_tags[i + 2], &new_tags[i + 1])
            || !same(&old_tags[i + 3], &new_tags[i + 2])
            || same(&old_tags[i], &old_tags[i + 1])
            || same(&old_tags[i + 1], &old_tags[i + 2])
            || same(&new_tags[i], &new_tags[i + 1])
            || same(&new_tags[i + 1], &new_tags[i + 2])
            || sum(&old_lengths[..i + 2])? != from
            || sum(&new_lengths[..=i])? != to
        {
            return None;
        }
        let removed = old_lengths[i + 1];
        let added = new_lengths[i + 2].checked_sub(old_lengths[i + 3])?;
        if removed > 64
            || added <= 0
            || added > removed.checked_mul(2)?
            || from.checked_sub(to)? != removed
        {
            return None;
        }
        Some(Self { removed, added })
    }
}

/// A non-block caret advances the final typed run into the existing blank
/// tail. Both native tags and every preceding run must remain unchanged.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct TailAdvance {
    pub(super) added: i32,
    pub(super) removed: i32,
}

impl TailAdvance {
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
        let typed = old_tags.len().checked_sub(2)?;
        if old_tags.len() != old_lengths.len()
            || new_tags.len() != new_lengths.len()
            || old_tags.len() != new_tags.len()
            || !old_tags.iter().zip(new_tags).all(|(a, b)| same(a, b))
            || same(&old_tags[typed], &old_tags[typed + 1])
            || old_lengths[..typed] != new_lengths[..typed]
            || sum(old_lengths)? != totals.0
            || sum(new_lengths)? != totals.1
            || sum(&old_lengths[..=typed])? != from
            || sum(&new_lengths[..=typed])? != to
        {
            return None;
        }
        let added = new_lengths[typed].checked_sub(old_lengths[typed])?;
        let removed = old_lengths[typed + 1].checked_sub(new_lengths[typed + 1])?;
        if !(1..=64).contains(&added)
            || removed <= 0
            || removed > added.checked_mul(2)?
            || to.checked_sub(from)? != added
        {
            return None;
        }
        Some(Self { added, removed })
    }

    pub(super) fn insertion<'a>(
        &self,
        old: &str,
        new: &'a str,
        from: i32,
        to: i32,
    ) -> Option<&'a str> {
        use super::PromptEdit;
        let (old_left, old_tail) = PromptEdit::split(old, from)?;
        let (new_left, new_tail) = PromptEdit::split(new, to)?;
        let inserted = new_left.strip_prefix(old_left)?;
        let (removed, remaining) = PromptEdit::split(old_tail, self.removed)?;
        if remaining != new_tail
            || !removed.chars().all(|ch| ch == ' ')
            || i32::try_from(inserted.chars().count()).ok()? != self.added
        {
            return None;
        }
        Some(inserted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_block_wide_advance_preserves_actual_run_shape() {
        let tags = [0, 1, 2, 1, 3, 1];
        let old = [4, 1, 1, 3, 1, 53];
        let new = [4, 1, 1, 3, 2, 51];
        assert_eq!(
            TailAdvance::plan((&tags, &old), (&tags, &new), (10, 11), (63, 62), u8::eq),
            Some(TailAdvance {
                added: 1,
                removed: 2
            })
        );
        for i in 0..tags.len() {
            let mut wrong = tags;
            wrong[i] = 99;
            assert!(
                TailAdvance::plan((&tags, &old), (&wrong, &new), (10, 11), (63, 62), u8::eq)
                    .is_none()
            );
        }
        for (new, cursors, total) in [
            ([3, 2, 1, 3, 2, 51], (10, 11), 62),
            ([4, 1, 1, 3, 2, 50], (10, 11), 61),
            ([4, 1, 1, 3, 2, 53], (10, 11), 64),
            ([4, 1, 1, 3, 2, 51], (9, 11), 62),
            ([4, 1, 1, 3, 2, 51], (10, 12), 62),
            ([4, 1, 1, 3, 2, 0], (10, 11), 11),
        ] {
            assert!(
                TailAdvance::plan((&tags, &old), (&tags, &new), cursors, (63, total), u8::eq)
                    .is_none()
            );
        }
        for a in 1..=64 {
            for r in 1..=2 * a {
                let old = [3, 2, 129];
                let new = [3, 2 + a, 129 - r];
                let tags = [0, 1, 2];
                assert_eq!(
                    TailAdvance::plan(
                        (&tags, &old),
                        (&tags, &new),
                        (5, 5 + a),
                        (134, 134 + a - r),
                        u8::eq
                    ),
                    Some(TailAdvance {
                        added: a,
                        removed: r
                    })
                );
            }
        }
    }

    #[test]
    fn non_block_advance_checks_exact_text_and_blank_consumption() {
        let plan = TailAdvance {
            added: 1,
            removed: 2,
        };
        let old = format!("name> abc界{}", " ".repeat(53));
        let new = format!("name> abc界中{}", " ".repeat(51));
        assert_eq!(plan.insertion(&old, &new, 10, 11), Some("中"));
        assert_eq!(
            plan.insertion(&old.replacen("界", "字", 1), &new, 10, 11),
            None
        );
        assert_eq!(
            plan.insertion(&old.replacen("  ", "x ", 1), &new, 10, 11),
            None
        );
        assert_eq!(plan.insertion(&old, &format!("{new}x"), 10, 11), None);
        assert_eq!(plan.insertion(&old, &new, 9, 11), None);
        assert_eq!(plan.insertion(&old, &new, 10, 12), None);
    }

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

    #[test]
    fn erase_entire_extra_run_without_shortening_the_retained_run() {
        let erased = [4, 1, 1, 1, 3, 1, 50];
        assert_eq!(
            MixedBlockErase::plan(
                (&NEW_TAGS, &NEW_LENGTHS),
                (&OLD_TAGS, &erased),
                (11, 10),
                (61, 61),
                u8::eq,
            ),
            Some(MixedBlockErase {
                removed: 1,
                added: 1
            })
        );
        // Retained run lengths and identities, not just the text, must agree.
        for index in 0..OLD_TAGS.len() {
            let mut tags = OLD_TAGS;
            tags[index] = 99;
            assert_eq!(
                MixedBlockErase::plan(
                    (&NEW_TAGS, &NEW_LENGTHS),
                    (&tags, &erased),
                    (11, 10),
                    (61, 61),
                    u8::eq,
                ),
                None
            );
        }
        for index in 0..erased.len() {
            let mut lengths = erased;
            lengths[index] = 0;
            assert_eq!(
                MixedBlockErase::plan(
                    (&NEW_TAGS, &NEW_LENGTHS),
                    (&OLD_TAGS, &lengths),
                    (11, 10),
                    (61, 61),
                    u8::eq,
                ),
                None
            );
        }
        for merged_with in [NEW_TAGS[4], NEW_TAGS[6]] {
            let mut tags = NEW_TAGS;
            tags[5] = merged_with;
            assert_eq!(
                MixedBlockErase::plan(
                    (&tags, &NEW_LENGTHS),
                    (&OLD_TAGS, &erased),
                    (11, 10),
                    (61, 61),
                    u8::eq,
                ),
                None
            );
        }
        assert_eq!(
            MixedBlockErase::plan(
                (&NEW_TAGS, &NEW_LENGTHS),
                (&OLD_TAGS, &erased),
                (11, 10),
                (60, 61),
                u8::eq,
            ),
            None
        );
        let shifted = [4, 1, 1, 1, 2, 1, 51];
        assert_eq!(
            MixedBlockErase::plan(
                (&NEW_TAGS, &NEW_LENGTHS),
                (&OLD_TAGS, &shifted),
                (11, 9),
                (61, 61),
                u8::eq,
            ),
            None
        );
        for cursors in [(10, 11), (11, 11), (12, 10), (11, 9)] {
            assert_eq!(
                MixedBlockErase::plan(
                    (&NEW_TAGS, &NEW_LENGTHS),
                    (&OLD_TAGS, &erased),
                    cursors,
                    (61, 61),
                    u8::eq,
                ),
                None
            );
        }
    }

    #[test]
    fn erase_is_bounded_and_requires_exact_reused_objects() {
        use std::rc::Rc;
        let tags: Vec<_> = (0..5).map(Rc::new).collect();
        let old = [&tags[0], &tags[1], &tags[4], &tags[2], &tags[3]];
        let new = [&tags[0], &tags[1], &tags[2], &tags[3]];
        for removed in 1..=64 {
            for added in 1..=2 * removed {
                assert_eq!(
                    MixedBlockErase::plan(
                        (&old, &[3, 2, removed, 1, 64]),
                        (&new, &[3, 2, 1, 64 + added]),
                        (5 + removed, 5),
                        (70 + removed, 70 + added),
                        |x, y| Rc::ptr_eq(x, y),
                    ),
                    Some(MixedBlockErase { removed, added })
                );
            }
        }
        for (removed, added) in [(65, 1), (1, 0), (1, 3), (1, -1)] {
            assert_eq!(
                MixedBlockErase::plan(
                    (&old, &[3, 2, removed, 1, 64]),
                    (&new, &[3, 2, 1, 64 + added]),
                    (5 + removed, 5),
                    (70 + removed, 70 + added),
                    |x, y| Rc::ptr_eq(x, y),
                ),
                None
            );
        }
        let equal_not_reused = Rc::new(1);
        let wrong = [&tags[0], &equal_not_reused, &tags[2], &tags[3]];
        assert_eq!(
            MixedBlockErase::plan(
                (&old, &[3, 2, 2, 1, 64]),
                (&wrong, &[3, 2, 1, 66]),
                (7, 5),
                (72, 72),
                |x, y| Rc::ptr_eq(x, y),
            ),
            None
        );
        assert_eq!(
            MixedBlockErase::plan(
                (&old, &[3, 2, i32::MAX, 1, 64]),
                (&new, &[3, 2, 1, 66]),
                (7, 5),
                (72, 72),
                |x, y| Rc::ptr_eq(x, y),
            ),
            None
        );
    }
}
