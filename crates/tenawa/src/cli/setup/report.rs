//! The report: what was done, how to undo each thing, and the one `Next:` line; and what the steps say that
//! are not the auto-start step or the outside address.

use super::*;

/// One thing setup did, and how to undo it.
pub(super) struct Done {
    what: &'static str,
    pub(super) did: String,
    pub(super) undo: Option<String>,
}

/// What setup did, in the order it did it.
pub(super) struct Report {
    pub(super) lang: Lang,
    pub(super) done: Vec<Done>,
    /// Whether a step failed (the others were still carried out).
    pub(super) failed: bool,
    /// Whether the program file lies inside a `node_modules` folder (`here::in_a_package_folder`).
    pub(super) in_a_package_folder: bool,
}

impl Report {
    pub(super) fn add(&mut self, en: &'static str, ko: &'static str, did: String, undo: Option<String>) {
        self.done.push(Done { what: self.lang.pick(en, ko), did, undo });
    }

    /// The steps carried out so far and how to undo each, without the closing lines of a whole report.
    pub(super) fn so_far(&self) -> String {
        let lang = self.lang;
        let mut text = format!(
            "{}\n",
            lang.pick("What setup did, and how to undo each thing:", "준비 명령이 한 일과 되돌리는 법:")
        );
        for done in &self.done {
            text.push_str(&format!("- {}: {}\n", done.what, done.did));
            if let Some(undo) = &done.undo {
                text.push_str(&format!("    {} {undo}\n", lang.pick("undo:", "되돌리기:")));
            }
        }
        text
    }

    pub(super) fn text(&self) -> String {
        let lang = self.lang;
        let mut text = self.so_far();
        text.push_str(&format!(
            "{} {PROGRAM} uninstall\n",
            lang.pick(
                "To take away everything setup made (the engine and tenawa's own files stay):",
                "준비 명령이 만든 것을 모두 걷어 내려면 (엔진과 tenawa 자료는 남습니다):"
            )
        ));
        if self.in_a_package_folder {
            text.push_str(&format!("{}\n", package_order(lang)));
        }
        text
    }
}

/// The line that says in which order to take tenawa away when the program file lies inside a
/// `node_modules` folder. It says what the path shows (a package manager put it there) and not
/// which one: bun, pnpm and yarn use that folder too, so npm is only the example.
fn package_order(lang: Lang) -> String {
    match lang {
        Lang::En => format!(
            "To take tenawa away later, run `{PROGRAM} uninstall` first, and only then remove the program with the package manager that installed it (with npm: `npm uninstall -g {PROGRAM}`): the program is inside a `node_modules` folder, where a package manager puts what it installs."
        ),
        Lang::Ko => format!(
            "나중에 tenawa 를 지울 때는 `{PROGRAM} uninstall` 을 먼저 실행하고, 그다음에 프로그램을 설치한 패키지 관리자로 프로그램을 지우세요 (npm 이면 `npm uninstall -g {PROGRAM}`). 프로그램이 `node_modules` 폴더 안에 있고, 패키지 관리자는 설치한 것을 그 폴더에 둡니다."
        ),
    }
}

/// Where to go after setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Next {
    /// `tenawa doctor` says what is left and how to fix it.
    Doctor,
    /// A computer that is to join: the join command, then `tenawa doctor`.
    JoinThenDoctor(String),
    /// A main computer with an outside address: connect a chat app.
    Connect,
}

/// The one `Next:` step of a run that went on to its end, the first that
/// holds: a failed step → `tenawa doctor`; a computer that is to join and
/// has not yet → its join command; one that is joined → `tenawa doctor`;
/// a main computer with an outside address `tenawa status` would show →
/// `tenawa connect`; any other main computer → `tenawa doctor`.
pub(super) fn next_step(failed: bool, role: Role, joined: bool, join: &str, usable_address: bool) -> Next {
    if failed {
        return Next::Doctor;
    }
    match (role, joined) {
        (Role::Member, false) => Next::JoinThenDoctor(join.to_string()),
        (Role::Member, true) => Next::Doctor,
        (Role::Main, _) if usable_address => Next::Connect,
        (Role::Main, _) => Next::Doctor,
    }
}

impl Next {
    /// The last line of what setup writes.
    pub(super) fn text(&self, lang: Lang) -> String {
        let label = lang.pick("Next:", "다음:");
        match (self, lang) {
            (Next::Doctor, Lang::En) => {
                format!("{label} `{PROGRAM} doctor` (it says what is left and how to fix it)\n")
            }
            (Next::Doctor, Lang::Ko) => {
                format!("{label} `{PROGRAM} doctor` (남은 일과 고치는 법을 알려 줍니다)\n")
            }
            (Next::Connect, Lang::En) => format!("{label} `{PROGRAM} connect` (connect a chat app)\n"),
            (Next::Connect, Lang::Ko) => format!("{label} `{PROGRAM} connect` (챗 앱을 연결합니다)\n"),
            (Next::JoinThenDoctor(join), Lang::En) => format!(
                "{label} run `{join}` (shown above); after the main computer has approved it, run `{PROGRAM} doctor`\n"
            ),
            (Next::JoinThenDoctor(join), Lang::Ko) => format!(
                "{label} `{join}` 을 실행하세요 (위에 보여 드린 명령입니다). 대표 컴퓨터가 승인한 뒤에 `{PROGRAM} doctor` 를 실행하세요\n"
            ),
        }
    }
}

/// What the capture step says when capture is switched off: the setting
/// is off, and what became of the capture line (`taken_out`: of how many
/// files it was taken out; `left`: a file may still hold it, which is
/// said after this).
pub(super) fn capture_off_did(lang: Lang, taken_out: usize, left: bool) -> String {
    match (taken_out, left, lang) {
        (0, false, Lang::En) => "off. No start-up file holds the capture line.".to_string(),
        (0, false, Lang::Ko) => "꺼짐. 붙잡기 줄이 있는 시작 파일이 없습니다.".to_string(),
        // Not "no file holds it": one does, or may, and could not be rewritten.
        (0, true, Lang::En) => "off, as far as the setting goes.".to_string(),
        (0, true, Lang::Ko) => "설정은 꺼짐.".to_string(),
        (files, _, Lang::En) => format!("off. The capture line was taken out of {files} file(s)."),
        (files, _, Lang::Ko) => format!("꺼짐. 붙잡기 줄을 파일 {files} 개에서 뺐습니다."),
    }
}

/// What the engine step says about the signature of the build it
/// installed: what was checked, and, where no signature covers what was
/// installed, that the install rests on the SHA-256 alone.
pub(super) fn signature_said(lang: Lang, signature: Signature) -> &'static str {
    match (signature, lang) {
        (Signature::NotChecked, _) => "",
        (Signature::NoneOnLinux, Lang::En) => {
            " On Linux no signature is checked (the engine's own installer checks none there either): this install rests on the SHA-256 alone."
        }
        (Signature::NoneOnLinux, Lang::Ko) => {
            " 리눅스에서는 서명을 확인하지 않습니다 (엔진의 설치 프로그램도 리눅스에서는 서명을 확인하지 않습니다). 이 설치는 SHA-256 확인에만 기대고 있습니다."
        }
        (Signature::Verified, Lang::En) => {
            " The signature of its app bundle was checked too (codesign), as the engine's own installer does."
        }
        (Signature::Verified, Lang::Ko) => {
            " 앱 번들의 서명도 확인했습니다 (codesign). 엔진의 설치 프로그램이 하는 것과 같습니다."
        }
        (Signature::BundleOnly, Lang::En) => {
            " The build's app bundle passed its signature check (codesign), but what was installed is the plain program beside the bundle (as the engine's own installer does for root), and no signature covers that one: this install rests on the SHA-256 alone."
        }
        (Signature::BundleOnly, Lang::Ko) => {
            " 빌드의 앱 번들은 서명 확인(codesign)을 통과했지만, 설치한 것은 번들 옆의 프로그램 파일이고 (엔진의 설치 프로그램이 root 에게 하는 방식입니다) 그 파일에는 서명이 걸려 있지 않습니다. 이 설치는 SHA-256 확인에만 기대고 있습니다."
        }
        (Signature::NoAppBundle, Lang::En) => {
            " It carries no app bundle, so there was no signature to check (the engine's own installer checks none for such a build either): this install rests on the SHA-256 alone."
        }
        (Signature::NoAppBundle, Lang::Ko) => {
            " 앱 번들이 들어 있지 않아 확인할 서명이 없었습니다 (엔진의 설치 프로그램도 이런 빌드의 서명은 확인하지 않습니다). 이 설치는 SHA-256 확인에만 기대고 있습니다."
        }
    }
}

/// The undo line of an engine this run installed into `folder`: tenawa
/// never removes it, and says what it knows about where it is. For an
/// engine installed as the app bundle that is not everything: the bundle
/// was put in place by the engine's own program.
pub(super) fn engine_undo(lang: Lang, folder: &str, app_bundle: bool) -> String {
    match (app_bundle, lang) {
        (false, Lang::En) => {
            format!(
                "tenawa never removes the engine; to remove it yourself, delete hc and herdr-core in {folder}"
            )
        }
        (false, Lang::Ko) => {
            format!(
                "tenawa 는 엔진을 지우지 않습니다. 직접 지우려면 {folder} 의 hc 와 herdr-core 를 지우세요"
            )
        }
        (true, Lang::En) => format!(
            "tenawa never removes the engine. It was installed as the app bundle by the engine's own program (`herdr-core --hc-install-bundle`): what tenawa knows is that herdr-core (and hc, where tenawa linked it) is in {folder}. Where that program put the bundle Herdr Core.app, and what else it placed, tenawa does not know: follow the engine's own documentation to remove it"
        ),
        (true, Lang::Ko) => format!(
            "tenawa 는 엔진을 지우지 않습니다. 엔진은 엔진 자신의 프로그램이 (`herdr-core --hc-install-bundle`) 앱 번들로 설치했습니다. tenawa 가 아는 것은 {folder} 에 herdr-core 가 (그리고 tenawa 가 링크를 걸었다면 hc 가) 있다는 것까지입니다. 그 프로그램이 앱 번들 Herdr Core.app 을 어디에 두었는지, 그 밖에 무엇을 두었는지는 tenawa 가 알지 못합니다. 지우려면 엔진의 문서를 따르세요"
        ),
    }
}

/// What the role step says on a computer that is to join and has not yet:
/// the command that joins it (`join`), and what its own `tenawa status`
/// shows until the join is approved. The label and the word for "no role"
/// are the ones `tenawa status` prints in that language.
pub(super) fn not_joined_said(lang: Lang, join: &str) -> String {
    let no_role = format!("{}: {}", role_label(lang), lang.none());
    match lang {
        Lang::En => format!(
            "member: not joined yet. Joining needs a person at the main computer, so setup does not wait for it. Run: {join}  (it shows a confirmation number; on the main computer run `tenawa approve <number>`) Until the join is approved this computer has no role (`tenawa status` shows `{no_role}`); once it is approved, its role is `member`."
        ),
        Lang::Ko => format!(
            "member: 아직 합류하지 않았습니다. 합류에는 대표 컴퓨터 앞의 사람이 필요하므로 준비 명령은 기다리지 않습니다. 실행하세요: {join}  (확인 번호가 나옵니다. 대표 컴퓨터에서 `tenawa approve <번호>` 를 실행합니다) 합류가 승인될 때까지 이 컴퓨터에는 역할이 없습니다 (`tenawa status` 에 `{no_role}`). 승인되면 역할이 `member` 가 됩니다."
        ),
    }
}

/// The exact command that joins this computer to its main computer.
pub(super) fn join_command(answers: &Answers) -> String {
    let mut command =
        format!("{PROGRAM} join {}", answers.main_address.as_deref().unwrap_or("<main computer's address>"));
    if let Some(host) = &answers.host {
        command.push_str(&format!(" --host {host}"));
    }
    if let Some(file) = &answers.ca_file {
        command.push_str(&format!(" --ca-file {file}"));
    }
    command
}
