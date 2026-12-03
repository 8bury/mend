#![forbid(unsafe_code)]

fn main() {
    rune::set_app_id("app.mend");
    if !rune::single_instance("app.mend") {
        return;
    }
    mend_app::login_item::repoint();
    let problems = mend_input::problems();
    for problem in &problems {
        eprintln!("mend: {problem}");
    }
    mend_app::shell::run(problems);
    rune::release_instance();
}
