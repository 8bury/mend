#![forbid(unsafe_code)]

fn main() {
    rune::set_app_id("app.mend");
    let problems = mend_input::problems();
    for problem in &problems {
        eprintln!("mend: {problem}");
    }
    mend_app::shell::run(problems);
}
