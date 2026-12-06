// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Working out expressions.

use danphe_calculator_engine::{Calculator, EvalError, Evaluator};

/// The result as the calculator shows it, or "error".
fn shown(evaluator: &mut Evaluator, expression: &str) -> String {
    match evaluator.evaluate(expression) {
        Ok(value) => Calculator::format(&value),
        Err(_) => "error".to_owned(),
    }
}

fn expect_results(cases: &[(&str, &str)]) {
    let mut evaluator = Evaluator::new();
    for &(expression, expected) in cases {
        assert_eq!(shown(&mut evaluator, expression), expected, "{expression:?}");
    }
}

/// Checks that a fresh evaluator fails on the expression in the way the
/// pattern describes.
macro_rules! expect_error {
    ($expression:expr, $error:pat) => {{
        let expression: &str = &$expression;
        let result = Evaluator::new().evaluate(expression);
        assert!(matches!(result, Err($error)), "{expression:?} gave {result:?}");
    }};
}

#[test]
fn arithmetic() {
    expect_results(&[
        ("1+2", "3"),
        ("2+3×4", "14"),
        ("10÷4", "2.5"),
        ("1÷3", "0.3333333333"),
        ("2÷3", "0.6666666667"),
        ("0.1+0.2", "0.3"),
        ("1-0.9", "0.1"),
        ("0.1×3", "0.3"),
        ("1÷3×3", "1"),
        ("10-2-3", "5"),
        ("100÷10÷5", "2"),
        ("8÷2×4", "16"),
        ("-5+2", "-3"),
        ("--5", "5"),
        ("+5", "5"),
        ("3×-2", "-6"),
        ("123456789×987654321", "121932631112635269"),
        (".5+.5", "1"),
        ("5.+1", "6"),
        ("007", "7"),
        ("300-1", "299"),
    ]);
}

#[test]
fn notation() {
    expect_results(&[("6/3*2", "4"), ("5−3", "2"), ("  1 +\t2  ", "3")]);
}

#[test]
fn percent() {
    expect_results(&[
        ("50%", "0.5"),
        ("200+10%", "220"),
        ("200-10%", "180"),
        ("200×10%", "20"),
        ("10%×200", "20"),
        ("200÷50%", "400"),
        ("50%%", "0.005"),
        ("100+-10%", "90"),
        ("100+50+10%", "165"),
        ("10%+5", "5.1"),
    ]);
}

#[test]
fn errors() {
    expect_error!("", EvalError::Empty);
    expect_error!("   ", EvalError::Empty);
    expect_error!("1+", EvalError::Syntax { .. });
    expect_error!("×2", EvalError::Syntax { .. });
    expect_error!("2 3", EvalError::Syntax { .. });
    expect_error!("1..2", EvalError::Syntax { .. });
    expect_error!(".", EvalError::Syntax { .. });
    expect_error!("%", EvalError::Syntax { .. });
    expect_error!("(1+2)", EvalError::Syntax { .. });
    expect_error!("2^3", EvalError::Syntax { .. });
    expect_error!("1e3", EvalError::Syntax { .. });
    expect_error!("1÷0", EvalError::DivisionByZero { .. });
    expect_error!("5÷(0)", EvalError::Syntax { .. });
    expect_error!(format!("1{}", "0".repeat(1000)), EvalError::Overflow);

    let mut evaluator = Evaluator::new();
    assert_eq!(evaluator.evaluate("1 + $"), Err(EvalError::Syntax { position: 4 }));
    assert_eq!(evaluator.evaluate("4÷0"), Err(EvalError::DivisionByZero { position: 1 }));
}

#[test]
fn limits() {
    let mut evaluator = Evaluator::new();
    let largest = "9".repeat(1000);
    assert_eq!(shown(&mut evaluator, &largest), largest);
    assert_eq!(evaluator.evaluate(&format!("{largest}+1")), Err(EvalError::Overflow));
    assert_eq!(evaluator.evaluate(&format!("{largest}×10")), Err(EvalError::Overflow));
    // Whole numbers keep every digit up to the limit.
    assert_eq!(shown(&mut evaluator, &format!("{largest}-{largest}+1")), "1");
    let power = format!("1{}", "0".repeat(998));
    assert_eq!(shown(&mut evaluator, &format!("{power}+1-{power}")), "1");
    // Below 10^-1000 is zero.
    assert_eq!(shown(&mut evaluator, &format!("0.{}1", "0".repeat(1000))), "0");
}

#[test]
fn ans() {
    let mut evaluator = Evaluator::new();
    assert_eq!(shown(&mut evaluator, "ans"), "0");
    assert_eq!(shown(&mut evaluator, "1÷3"), "0.3333333333");
    assert_eq!(shown(&mut evaluator, "ans×3"), "1");
    // A failed evaluation keeps ans.
    assert_eq!(shown(&mut evaluator, "1÷0"), "error");
    assert_eq!(shown(&mut evaluator, "ans+1"), "2");
    assert_eq!(evaluator.ans().to_string(), "2");
}
