//! HDR on several displays at once, which is how Windows switches it: which ones Bloom turned on, and
//! only those go back.

/// Turns HDR on wherever it is off, or off again where Bloom turned it on. `displays` holds those
/// that can do HDR, with whether it is on, if that is known. `set` switches one; `switched` is what
/// Bloom turned on and has not turned off yet. Goes on after a display that refuses.
pub(super) fn switch<T: Clone + PartialEq>(
    displays: &[(T, Option<bool>)], switched: &mut Vec<T>, enabled: bool, mut set: impl FnMut(&T) -> Result<(), Refusal>,
) -> Result<(), String> {
    let mut failure = None;
    for (display, state) in displays {
        let is_ours = switched.contains(display);
        if !enabled && !is_ours { continue; }
        let result = if *state == Some(enabled) { Ok(()) } else { set(display) };
        // One that was asked and does not confirm may still have switched, so it stays to be restored.
        if enabled && !is_ours && *state != Some(true) && !matches!(result, Err(Refusal::Unchanged(_))) { switched.push(display.clone()); }
        if !enabled && result.is_ok() { switched.retain(|one| one != display); }
        if let Err(Refusal::Unchanged(reason) | Refusal::Unclear(reason)) = result { failure = Some(reason); }
    }
    failure.map_or(Ok(()), Err)
}

pub(super) enum Refusal {
    Unchanged(String),
    /// It took the request, and did not confirm it.
    Unclear(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Switches and says which displays were asked.
    fn run(displays: &mut [(char, Option<bool>)], switched: &mut Vec<char>, enabled: bool) -> String {
        let mut asked = String::new();
        switch(displays, switched, enabled, |one| { asked.push(*one); Ok(()) }).unwrap();
        for (display, state) in displays { if asked.contains(*display) { *state = Some(enabled); } }
        asked
    }

    #[test]
    fn only_what_was_switched_goes_back() {
        let (mut displays, mut switched) = ([('a', Some(true)), ('b', Some(false))], Vec::new());
        assert_eq!(run(&mut displays, &mut switched, true), "b");
        assert_eq!(run(&mut displays, &mut switched, true), "", "the next film");
        assert_eq!(run(&mut displays, &mut switched, false), "b");
        assert_eq!(displays, [('a', Some(true)), ('b', Some(false))]);
        assert_eq!(run(&mut displays, &mut switched, false), "");
    }

    #[test]
    fn a_refusal_does_not_stop_the_others() {
        let mut switched = Vec::new();
        let displays = [('a', Some(false)), ('b', Some(false)), ('c', Some(false))];
        let result = switch(&displays, &mut switched, true, |one| match one {
            'a' => Err(Refusal::Unchanged("no".into())),
            'b' => Err(Refusal::Unclear("late".into())),
            _ => Ok(()),
        });
        assert_eq!((result, switched.as_slice()), (Err("late".into()), &['b', 'c'][..]));
        // What does not go back is tried again the next time.
        let displays = [('b', Some(true)), ('c', Some(true))];
        let result = switch(&displays, &mut switched, false, |one| if *one == 'b' { Err(Refusal::Unchanged("no".into())) } else { Ok(()) });
        assert_eq!((result, switched.as_slice()), (Err("no".into()), &['b'][..]));
    }
}
