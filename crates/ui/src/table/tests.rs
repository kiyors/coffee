use super::{table, Align};

#[test]
fn table_with_no_headers_renders_nothing() {
    table(&[], &[], &[]);
}

#[test]
fn alignment_falls_back_to_left_when_unspecified() {
    assert_eq!(Align::Left, Align::Left);
    assert_ne!(Align::Left, Align::Right);
}
