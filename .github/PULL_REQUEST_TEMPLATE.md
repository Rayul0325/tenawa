<!--
Security problem? Do not open a pull request for it. Use the Security tab of
this repository and press "Report a vulnerability" (see SECURITY.md).
-->

## What this changes and why

## The issue, if there is one

Needed first when the change alters what an outside caller sees (a tool, an error code, a level, what is hidden or redacted, a setting, an alert): see CONTRIBUTING.md.

## Checks

- [ ] `just check` exits 0. Exit code and the count of tests that passed:
- [ ] No test touches a real engine, real sessions, a real home folder, shell start-up files, an autostart registration or a tunnel.
- [ ] A guard (a check, a condition or a limit) that this change adds has a test that fails without it, and only that test fails.
- [ ] User pages come in English and Korean pairs, and the pair is changed together. A change to a tool, command, setting or known limit changes the pages that describe it.
- [ ] No key, token, outside address or screen of a real session is in the change, its tests or this description.

## What you could not check
