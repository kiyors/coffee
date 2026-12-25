use super::Printer;

#[test]
fn a_quiet_printer_is_flagged_and_a_loud_one_is_not() {
    assert!(Printer::quiet(true).is_quiet());
    assert!(!Printer::quiet(false).is_quiet());
}

#[test]
fn quiet_never_panics_on_any_output_kind() {
    let printer = Printer::quiet(true);
    printer.heading("heading");
    printer.rule();
    printer.step("nh", &["clean".to_string()]);
    printer.ok("ok");
    printer.warn("warn");
    printer.dry_run("dry run");
    printer.success("success");
    printer.line("line");
    printer.note("note");
    printer.failure("failure");
    printer.fatal("fatal");

    let loud = Printer::quiet(false);
    assert!(!loud.is_quiet());
    loud.rule();
}
