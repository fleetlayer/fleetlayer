#[test]
fn a_refusal_reads_in_words() {
    assert_eq!(
        super::refused_summary("notes@laptop", "gpu@build", "use_tool"),
        "Refused: notes on laptop can't use gpu on build"
    );
    assert_eq!(
        super::refused_summary("api@laptop", "web@spare", "message (rate limit)"),
        "Refused: api on laptop can't message web on spare (rate limit)"
    );
    assert_eq!(super::refused_summary("-@x", "-@y", "start"), "Refused: x can't start a session on y");
}
