//! Opening the window: each renderer in turn, best first, until one
//! starts. On Windows that is Direct3D 12 (wgpu), which also runs without
//! a graphics driver, then OpenGL (glow).

use std::cell::Cell;
use std::fmt::Display;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

/// Why the window did not open: one line per renderer tried.
#[derive(Debug, PartialEq)]
pub struct Failed(pub Vec<String>);

/// Calls `run` with each renderer until one succeeds. `run` sets the flag
/// it is given once the app is created: after that a failure is final and
/// no other renderer is tried, so the user never gets a second window. A
/// panic before that point counts as a failure of the renderer; after it,
/// the panic goes on.
pub fn first_that_runs<R: Copy + Display>(
    renderers: &[R],
    mut run: impl FnMut(R, &Cell<bool>) -> Result<(), String>,
) -> Result<(), Failed> {
    let mut errors = Vec::new();
    for &r in renderers {
        let started = Cell::new(false);
        let outcome = catch_unwind(AssertUnwindSafe(|| run(r, &started)));
        let error = match outcome {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(e)) => e,
            Err(p) if started.get() => resume_unwind(p),
            Err(p) => panic_text(p.as_ref()),
        };
        errors.push(format!("{r}: {error}"));
        if started.get() {
            break;
        }
    }
    Err(Failed(errors))
}

fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_renderer_used_when_first_fails() {
        let mut tried = Vec::new();
        let r = first_that_runs(&["wgpu", "glow"], |r, _| {
            tried.push(r);
            if r == "wgpu" {
                Err("no adapter".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(r, Ok(()));
        assert_eq!(tried, ["wgpu", "glow"]);
    }

    #[test]
    fn first_renderer_that_works_is_the_only_one() {
        let mut tried = Vec::new();
        let r = first_that_runs(&["wgpu", "glow"], |r, _| {
            tried.push(r);
            Ok(())
        });
        assert_eq!(r, Ok(()));
        assert_eq!(tried, ["wgpu"]);
    }

    #[test]
    fn panic_before_start_falls_back() {
        let r = first_that_runs(&["wgpu", "glow"], |r, _| {
            if r == "wgpu" {
                panic!("device lost");
            }
            Ok(())
        });
        assert_eq!(r, Ok(()));
    }

    #[test]
    fn all_failures_are_reported() {
        let r = first_that_runs(&["wgpu", "glow"], |r, _| {
            if r == "wgpu" {
                panic!("device lost");
            }
            Err("opengl 2.0+ required".into())
        });
        assert_eq!(
            r,
            Err(Failed(vec![
                "wgpu: device lost".into(),
                "glow: opengl 2.0+ required".into()
            ]))
        );
    }

    #[test]
    fn failure_after_start_is_final() {
        let mut tried = Vec::new();
        let r = first_that_runs(&["wgpu", "glow"], |r, started| {
            tried.push(r);
            started.set(true);
            Err("lost the window".into())
        });
        assert_eq!(r, Err(Failed(vec!["wgpu: lost the window".into()])));
        assert_eq!(tried, ["wgpu"]);
    }

    #[test]
    fn panic_after_start_goes_on() {
        let r = catch_unwind(|| {
            first_that_runs(&["wgpu", "glow"], |_, started| {
                started.set(true);
                panic!("bug in the app")
            })
        });
        assert!(r.is_err());
    }
}
