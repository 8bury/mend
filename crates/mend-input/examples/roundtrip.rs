use std::thread;
use std::time::Duration;

use mend_input::Error;

const WAIT: Duration = Duration::from_secs(3);

fn main() {
    for problem in mend_input::problems() {
        println!("problem: {problem}");
    }
    println!("Mend roundtrip");
    println!("Select the text to correct in any app, then leave the focus there.");
    println!("Reading the selection in {} seconds.", WAIT.as_secs());
    thread::sleep(WAIT);

    let selection = match mend_input::capture() {
        Ok(selection) => selection,
        Err(error) => {
            println!("capture failed: {error}");
            return;
        }
    };
    println!("captured: {:?}", selection.text);

    let corrected = corrected(&selection.text);
    println!("corrected: {corrected:?}");

    match mend_input::replace(selection, &corrected) {
        Ok(()) => println!("replaced the selection and put the clipboard back"),
        Err(Error::SelectionChanged) => {
            println!("the selection changed, so nothing was replaced; the clipboard is back");
        }
        Err(error) => println!("replace failed: {error}"),
    }
}

fn corrected(text: &str) -> String {
    let fixed = text.replace("teh", "the");
    let mut rest = fixed.chars();
    match rest.next() {
        Some(first) => first.to_uppercase().collect::<String>() + rest.as_str(),
        None => fixed,
    }
}
