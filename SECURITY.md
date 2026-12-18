# Security policy

How to report a vulnerability in tenawa, and what counts as one.

한국어: [SECURITY.ko.md](SECURITY.ko.md)

## How to report

Use GitHub's private vulnerability reporting on this repository: open the **Security** tab and press **Report a vulnerability**. Only the people who look after the repository can read the report.

This is the only channel. There is no e-mail address for security reports.

Do not describe a vulnerability in a public issue, a pull request or a discussion. If the **Report a vulnerability** button is not there, open an issue that says only that you could not find the private reporting page, and put no details in it.

## What counts as a vulnerability

tenawa lets a chat app or an agent see and steer the terminals of your computers, so what it promises about who can do what is its security. [guide/security.md](guide/security.md) is the full statement. These promises are the ones whose breaking we want to hear about:

- **A hidden session never shows to an outside caller.** A session hidden with `tenawa hide`, and what remains of it after it ended hidden, does not appear in a result, a list, a history line, an alert or a webhook that a connection gets ([Hiding](guide/security.md#hiding)).
- **A secret is never printed.** A key, a token or a webhook key does not show in a log, an error, the record of calls, an output or a test output. At most it shows as present or absent, or by its last few characters ([Redaction](guide/security.md#redaction), [What is stored and what is recorded](guide/security.md#what-is-stored-and-what-is-recorded)).
- **No door opens by itself.** An outside connection exists only after you approve it on your own computer and choose its level. There is no default level, and the service listens only on `127.0.0.1` ([How a connection comes to exist](guide/security.md#how-a-connection-comes-to-exist)).
- **The two levels hold.** A `view` connection can only read. Anything a `view` connection can do that needs `full` is a vulnerability ([The two levels](guide/security.md#the-two-levels)).
- **A file address works once.** The one-time address of a file link serves one file, once, within ten minutes, and only from the folder the session was started in (an upload only into its `tenawa-received` folder). A second use, a use after the ten minutes, a file from elsewhere, or a file that overwrites another, is a vulnerability ([File links](guide/security.md#file-links)).

## What is not a new finding

Two sections of the same page say where tenawa stops, so that you can tell a known limit from something new:

- [Known limits](guide/security.md#known-limits) lists what tenawa does today and does not claim to prevent. For example, a `full` connection can run any command on your computers and so can get around hiding, and redaction goes by the shape of the text and can miss a secret. Such a limit is documented behavior, not a vulnerability. If you find a way past what the limit says, that is a finding: tell us.
- [What was never verified](guide/security.md#what-was-never-verified) lists what has not been tried on a real computer, for example Linux on a person's computer. A failure there is a bug, and a report of it is welcome, but it is not something the documents ever promised.

If you cannot tell which it is, report it.

## What to include

- The version (`tenawa --version`), the operating system, and how tenawa was installed.
- What you did, step by step, and what you saw, so that someone else can repeat it. Say which promise above it breaks.
- Whether it needs an outside address, a connection (and at which level), a joined computer, or only a program on the same computer.

## What not to paste

A report is private, but do not put the following in it, or in anything else you send:

- keys, tokens, webhook keys, and the contents of tenawa's own files that hold them;
- your real outside address, and the addresses and names of your computers;
- the screen of a real session, or anything else a real session printed.

Replace them with placeholders (`<key>`, `<outside address>`). If the finding needs a real value to show, say so and describe it instead.

## Which version is supported

The latest release. Until there is a first release, the latest state of the `main` branch. Older releases are not patched.

## What to expect

We do not promise a time for an answer or for a fix.
