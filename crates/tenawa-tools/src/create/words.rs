//! The fixed words tenawa gives to an error it builds itself for a start
//! that failed before the engine ran the program, so that the call history
//! says why afterwards (decision 0114). One word per reason the code already
//! tells apart; each has the shape `tenawa_store::kind_word` keeps. A closed
//! list: no word is made from a sentence, a path or anything a caller or the
//! engine sent.

/// The launcher ended with 127: the program, or an interpreter named on its
/// first line (`node` for a program that starts with `#!/usr/bin/env node`),
/// was not found on the engine's search path (often it is on the search path
/// of the person's own shell only). A program that itself ends with 127 within
/// the launcher's short look gives the same word.
///
/// On Windows there is no launcher: the word is for a program (or `git.exe`)
/// that tenawa did not find before anything was started, and for a batch file
/// that ended at once with the command prompt's code 9009.
pub const PROGRAM_NOT_FOUND: &str = "program_not_found";
/// The launcher found something of that name that cannot be run.
pub const PROGRAM_NOT_RUNNABLE: &str = "program_not_runnable";
/// The engine ran a short program for tenawa (`git` and the like) and its
/// answer about it could not be read.
pub const ENGINE_ANSWER_UNREADABLE: &str = "engine_answer_unreadable";

/// Every word of the list.
pub const OWN_WORDS: [&str; 3] = [PROGRAM_NOT_FOUND, PROGRAM_NOT_RUNNABLE, ENGINE_ANSWER_UNREADABLE];
