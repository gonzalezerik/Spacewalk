//! Runs a short JavaScript program that prints a picture. The interpreter has no
//! files, network, timers or modules; the program can only compute and print.
use anyhow::{Result, anyhow};
use boa_engine::{Context, JsNativeError, JsValue, NativeFunction, Source, js_string};
use std::cell::RefCell;

const MAX_LOOPS: u64 = 2_000_000;
const MAX_OUTPUT: usize = 2 * 1024 * 1024;

thread_local! {
    static PRINTED: RefCell<String> = const { RefCell::new(String::new()) };
}

pub fn run(program: &str) -> Result<String> {
    PRINTED.take();
    let mut context = Context::default();
    let limits = context.runtime_limits_mut();
    limits.set_loop_iteration_limit(MAX_LOOPS);
    limits.set_recursion_limit(256);
    let print = NativeFunction::from_fn_ptr(|_, values, context| {
        for value in values {
            let text = value.to_string(context)?.to_std_string_lossy();
            PRINTED.with_borrow_mut(|out| {
                if out.len() + text.len() > MAX_OUTPUT {
                    return Err(JsNativeError::range().with_message("too much output"));
                }
                out.push_str(&text);
                out.push('\n');
                Ok(())
            })?;
        }
        Ok(JsValue::undefined())
    });
    context
        .register_global_callable(js_string!("print"), 1, print)
        .and_then(|()| {
            // Models reach for console.log out of habit.
            context.eval(Source::from_bytes("var console = { log: print };"))
        })
        .and_then(|_| context.eval(Source::from_bytes(program)))
        .map_err(|e| anyhow!("the picture program failed: {e}"))?;
    Ok(PRINTED.take())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prints_and_computes() {
        let out = run(
            "const a=[1,2,3].map(x=>x*x); print(`${a.join()}`); console.log(Math.round(Math.PI))",
        );
        assert_eq!(out.unwrap(), "1,4,9\n3\n");
    }

    #[test]
    fn endless_and_impossible_programs_end() {
        for program in [
            "while(true){}",
            "function f(){f()} f()",
            "require('fs')",
            "fetch('http://localhost')",
            "let s='x'; for(;;) print(s+=s)",
        ] {
            assert!(run(program).is_err(), "{program}");
        }
    }
}
