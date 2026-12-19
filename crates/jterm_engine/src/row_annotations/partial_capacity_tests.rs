use super::*;

fn write(
    slot: &mut Option<Arc<RowAnnotations>>,
    span: Range<usize>,
    column: usize,
    text: &ClusterText,
) {
    if let Some(plan) = RowAnnotations::overwrite_or_plan_text(slot, span, column, text) {
        Arc::make_mut(slot.as_mut().unwrap()).write_text(plan, column, text.clone());
    }
}

#[test]
fn partial_capacity_normalization_matches_forced_cow_after_each_write() {
    let original_text = ClusterText::Shared(Arc::from("e\u{301}"));
    let different_text = ClusterText::short("o\u{302}").unwrap();
    for count in 1..=12 {
        let mut source = RowAnnotations::with_text(0, original_text.clone());
        for index in 1..count {
            let unique = Arc::get_mut(&mut source).unwrap();
            let plan = unique
                .prepare_text_write(index * 3, original_text.len())
                .unwrap();
            unique.write_text(plan, index * 3, original_text.clone());
        }
        for start in 0..count * 3 + 1 {
            for width in [2, 4] {
                for text in [&original_text, &different_text] {
                    for sharing in 0..3 {
                        let (mut actual, mut expected) = (
                            Some(source.clone_for_replay()),
                            Some(source.clone_for_replay()),
                        );
                        let frame_actual = (sharing == 1).then(|| actual.as_ref().unwrap().clone());
                        let frame_expected =
                            (sharing == 1).then(|| expected.as_ref().unwrap().clone());
                        let weak_actual =
                            (sharing == 2).then(|| Arc::downgrade(actual.as_ref().unwrap()));
                        let weak_expected =
                            (sharing == 2).then(|| Arc::downgrade(expected.as_ref().unwrap()));
                        for step in 0..2 {
                            let column = start + usize::from(width == 4);
                            let span = start..start + width;
                            let needed =
                                expected.as_ref().is_some_and(|row| row.end() > span.start);
                            let old_owner = needed.then(|| expected.as_ref().unwrap().clone());
                            let omit = !needed
                                || RowAnnotations::prepare_partial_copy(&mut actual, span.clone());
                            let new_owner = (!omit).then(|| actual.as_ref().unwrap().clone());
                            write(&mut expected, span.clone(), column, text);
                            write(&mut actual, span, column, text);
                            drop(old_owner);
                            drop(new_owner);
                            let a = actual.as_ref().unwrap();
                            let b = expected.as_ref().unwrap();
                            assert_eq!(a, b, "count={count} start={start} width={width} sharing={sharing} step={step}");
                            assert_eq!(a.cells.capacity(), b.cells.capacity());
                            assert_eq!(a.retained_bytes(), b.retained_bytes());
                            assert_eq!(frame_actual, frame_expected);
                            assert_eq!(
                                weak_actual
                                    .as_ref()
                                    .and_then(std::sync::Weak::upgrade)
                                    .is_some(),
                                weak_expected
                                    .as_ref()
                                    .and_then(std::sync::Weak::upgrade)
                                    .is_some()
                            );
                        }
                    }
                }
            }
        }
    }
}
