use collapse::{collapse, csv_fields};

#[test]
fn collapses_middle_and_trim() {
    assert_eq!(collapse("  a   b\tc \n"), "a b c");
}

#[test]
fn single_word_untouched() {
    assert_eq!(collapse("hello"), "hello");
}

#[test]
fn only_whitespace_is_empty() {
    assert_eq!(collapse("   \n\t "), "");
}

#[test]
fn newline_inside_words() {
    assert_eq!(collapse("one\ntwo"), "one two");
}

#[test]
fn csv_trims_both_sides() {
    assert_eq!(csv_fields("a , b,c  "), vec!["a", "b", "c"]);
}

#[test]
fn csv_empty_line_is_one_empty_field() {
    assert_eq!(csv_fields(""), vec![""]);
}
