// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Keys, results and history.

use danphe_calculator_engine::{Calculator, EvalError};

/// The expression after pressing each key in turn, from empty.
fn typed(keys: &[&str]) -> String {
    let mut calculator = Calculator::new();
    for key in keys {
        calculator.press(key);
    }
    calculator.expression().to_owned()
}

fn press_all(calculator: &mut Calculator, keys: &[&str]) {
    for key in keys {
        calculator.press(key);
    }
}

#[test]
fn results_and_history() {
    let mut calculator = Calculator::new();
    assert_eq!(calculator.calculate("1+2").as_deref(), Ok("3"));
    assert_eq!(calculator.calculate("7×8").as_deref(), Ok("56"));
    // The same text as its result adds nothing.
    assert_eq!(calculator.calculate("56").as_deref(), Ok("56"));
    assert!(calculator.calculate("1÷0").is_err());
    assert!(matches!(
        calculator.last_result(),
        Some(Err(EvalError::DivisionByZero { .. }))
    ));
    assert!(calculator.calculate("").is_err());
    assert_eq!(calculator.history(), ["1+2 = 3", "7×8 = 56"]);
    calculator.clear_history();
    assert!(calculator.history().is_empty());
}

#[test]
fn goes_on_from_the_full_result() {
    let mut calculator = Calculator::new();
    assert_eq!(calculator.calculate("1÷3").as_deref(), Ok("0.3333333333"));
    assert_eq!(calculator.calculate("0.3333333333×3").as_deref(), Ok("1"));
    assert_eq!(calculator.history().last().map(String::as_str), Some("0.3333333333×3 = 1"));
    // More digits after it make another number.
    assert_eq!(calculator.calculate("2÷3").as_deref(), Ok("0.6666666667"));
    assert_eq!(calculator.calculate("0.66666666671×3").as_deref(), Ok("2.0000000001"));
    // The result typed again by hand elsewhere in the expression is taken as typed.
    assert_eq!(calculator.calculate("1÷3").as_deref(), Ok("0.3333333333"));
    assert_eq!(calculator.calculate("3×0.3333333333").as_deref(), Ok("0.9999999999"));
    // Percent goes on from the full value too.
    assert_eq!(calculator.calculate("2÷3").as_deref(), Ok("0.6666666667"));
    assert_eq!(calculator.calculate("0.6666666667×150%").as_deref(), Ok("1"));
}

#[test]
fn backspace() {
    assert_eq!(Calculator::backspace("123"), "12");
    assert_eq!(Calculator::backspace("1"), "");
    assert_eq!(Calculator::backspace(""), "");
    // A character of several bytes goes whole.
    assert_eq!(Calculator::backspace("6×"), "6");
    assert_eq!(Calculator::backspace("6÷2"), "6÷");
}

#[test]
fn operators() {
    // An operator first follows a 0.
    assert_eq!(typed(&["+"]), "0+");
    assert_eq!(typed(&["−", "5"]), "0−5");
    assert_eq!(typed(&["×"]), "0×");
    // Another operator replaces it.
    assert_eq!(typed(&["7", "+", "×"]), "7×");
    assert_eq!(typed(&["7", "×", "−", "÷"]), "7÷");
    // A point before it goes.
    assert_eq!(typed(&["5", ".", "+"]), "5+");
    assert_eq!(typed(&["5", "%", "+", "2"]), "5%+2");
}

#[test]
fn numbers() {
    // A lone 0 gives way to the digit; more zeros do nothing.
    assert_eq!(typed(&["0", "7"]), "7");
    assert_eq!(typed(&["0", "0", "0"]), "0");
    assert_eq!(typed(&["1", "+", "0", "5"]), "1+5");
    assert_eq!(typed(&["1", "0", "0"]), "100");
    // 00 is a single 0 where a number starts.
    assert_eq!(typed(&["00"]), "0");
    assert_eq!(typed(&["00", "00"]), "0");
    assert_eq!(typed(&["1", "+", "00"]), "1+0");
    assert_eq!(typed(&["3", "00"]), "300");
    assert_eq!(typed(&["0", ".", "00"]), "0.00");
    // One point to a number, after a 0 where it starts.
    assert_eq!(typed(&["."]), "0.");
    assert_eq!(typed(&["1", "+", "."]), "1+0.");
    assert_eq!(typed(&["1", ".", "5", "."]), "1.5");
    assert_eq!(typed(&["1", ".", "5", "+", "2", "."]), "1.5+2.");
    assert_eq!(typed(&["0", ".", "0", "5"]), "0.05");
    // Nothing after a %.
    assert_eq!(typed(&["5", "%", "3"]), "5%");
    assert_eq!(typed(&["5", "%", "."]), "5%");
}

#[test]
fn percent_key() {
    assert_eq!(typed(&["%"]), "");
    assert_eq!(typed(&["5", "+", "%"]), "5+");
    assert_eq!(typed(&["5", "%", "%"]), "5%");
    assert_eq!(typed(&["5", ".", "%"]), "5%");
}

#[test]
fn equals_and_results() {
    let mut calculator = Calculator::new();
    press_all(&mut calculator, &["=", "7", "+", "="]);
    // Nothing to work out yet.
    assert_eq!(calculator.expression(), "7+");
    assert!(calculator.history().is_empty());
    press_all(&mut calculator, &["8", "="]);
    assert_eq!(calculator.expression(), "15");
    // An operator goes on from the result, a digit starts again.
    calculator.press("×");
    assert_eq!(calculator.expression(), "15×");
    press_all(&mut calculator, &["2", "="]);
    assert_eq!(calculator.expression(), "30");
    calculator.press("4");
    assert_eq!(calculator.expression(), "4");
    press_all(&mut calculator, &["=", "."]);
    assert_eq!(calculator.expression(), "0.");
    assert_eq!(calculator.history(), ["7+8 = 15", "15×2 = 30"]);
    // A result taken back by backspace is a number to type on.
    press_all(
        &mut calculator,
        &[Calculator::CLEAR, "9", "×", "9", "=", Calculator::BACKSPACE, "1"],
    );
    assert_eq!(calculator.expression(), "81");
}

#[test]
fn clear_key() {
    let mut calculator = Calculator::new();
    press_all(&mut calculator, &["1", "+", "2", "=", "3"]);
    calculator.press(Calculator::CLEAR);
    assert_eq!(calculator.expression(), "");
    assert_eq!(calculator.history().len(), 1);
    calculator.press(Calculator::CLEAR);
    assert!(calculator.history().is_empty());
}
