//! The tool `file_link`: its inputs, its refusals and their order, and where a file may lie ([`resolve`]) or
//! land ([`landing`]).

use super::*;

/// The longest `path` a caller may give, in characters.
const MAX_PATH_CHARS: usize = 4096;
/// The longest session id a caller may give, in characters.
const MAX_ID_CHARS: usize = 200;
/// The longest `request` a caller may give, in characters (a request this
/// program made is 32).
const MAX_REQUEST_CHARS: usize = 200;

/// The actions of the tool.
const ACTIONS: &[&str] = &["download", "upload", "status"];

/// The tools of this module, for `extra_tools`: `file_link`, whose links
/// are kept in `links`.
pub fn tools(links: FileLinks) -> Vec<SharedTool> {
    vec![Arc::new(FileLink { links })]
}

pub(super) struct FileLink {
    pub(super) links: FileLinks,
}

pub(super) fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidInput, message)
}

pub(super) fn unsupported(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::Unsupported, message)
}

/// What every refusal of `status` says: there is no such upload, or it is
/// not this caller's to ask about, or its session is out of sight. One
/// sentence for all of them.
pub(super) fn no_such_upload() -> ToolError {
    ToolError::new(ErrorCode::NotFound, "There is no such upload.")
}

/// The refusal when [`MAX_FILE_LINKS`] links are alive.
pub(super) fn too_many_links(full: Full) -> ToolError {
    ToolError::new(
        ErrorCode::SlowDown,
        format!("{MAX_FILE_LINKS} file links are alive already; try again in {} s.", full.retry_after_s),
    )
    .with("retry_after_s", full.retry_after_s)
}

impl Tool for FileLink {
    fn name(&self) -> &'static str {
        "file_link"
    }

    fn about(&self) -> &'static str {
        "Make a one-time address by which a browser moves one file between a person and a session's folder (for apps connected from outside; the file's contents never pass through the chat), or ask what became of one. Action `download`: an address from which one file of the folder the session was started in is fetched; for a session of a joined computer (id `<host>/<id>`) the path is a path on that computer. Action `upload`: an address by which one file is put into the folder `tenawa-received` of that folder, on the computer the session is on (for a session of a joined computer, id `<host>/<id>`, the folder is on that computer and the saved name begins with the time of that computer's clock); the answer holds a `request` to ask `status` with. Action `status`: what became of an upload (`waiting`, `receiving`, `received` with its `path`, `name` and `bytes`, `failed`, `expired`). Opening an address shows a page and uses nothing; the button (or the page's script) uses it, once. An address works for ten minutes and is its own key: share it only with the person who should get or give the file. Nothing tells the session that a file arrived: say so with `say`."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new()
            .required(
                "action",
                Kind::Word(ACTIONS),
                "What to do: download, upload, or status (what became of an upload).",
            )
            .optional(
                "id",
                Kind::text(MAX_ID_CHARS),
                "For download and upload (required): the session: its id, `<host>/<id>`, or its name.",
            )
            .optional(
                "path",
                Kind::text(MAX_PATH_CHARS),
                "For download only (required): the file, relative to the folder the session was started in, or a full path inside it (on the computer the session is on). Not a folder, at most 64 MiB.",
            )
            .optional(
                "request",
                Kind::text(MAX_REQUEST_CHARS),
                "For status only (required): the `request` an upload answered with.",
            )
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let action = input.required_text("action")?;
            belongs_to(action, &input)?;
            match action {
                "download" => self.download(call, &input).await,
                "upload" => self.upload(call, &input).await,
                _ => self.status_of(call, &input).await,
            }
        })
    }
}

/// Whether the inputs are the ones of `action`: each action takes its own
/// (`download`: `id` and `path`; `upload`: `id`; `status`: `request`), asks
/// for them, and refuses another action's input rather than ignoring it.
fn belongs_to(action: &str, input: &Input) -> ToolResult<()> {
    let own: &[&str] = match action {
        "download" => &["id", "path"],
        "upload" => &["id"],
        _ => &["request"],
    };
    for key in ["id", "path", "request"] {
        if input.has(key) && !own.contains(&key) {
            return Err(invalid(format!("`{key}` is not an input of `{action}`.")));
        }
    }
    if action != "status" && !input.has("id") {
        return Err(invalid("`id` is required."));
    }
    if action == "status" && !input.has("request") {
        return Err(invalid("`request` is required."));
    }
    Ok(())
}

impl FileLink {
    /// Who asks: a connection of an app that connected from outside. The
    /// first question of every action.
    pub(super) fn maker_of(call: &Call) -> ToolResult<&str> {
        call.caller().connection_id().ok_or_else(|| {
            unsupported(
                "File links are made for the apps connected from outside; the command line and the sessions on this computer have no use for them.",
            )
        })
    }

    /// The addresses of the entrance, when an address that opens from outside
    /// can be given at all: the entrance listens, the settings do not close
    /// it, and there is an outside address.
    fn entrance_of(&self, call: &Call) -> ToolResult<Addresses> {
        let Some(bound) = self.links.bound() else {
            return Err(unsupported(
                "The remote entrance of this computer is not listening, so there is no address to give.",
            ));
        };
        let settings = call.settings();
        if super::super::http::closed_by_choice(settings).is_some() {
            return Err(unsupported(
                "The remote entrance of this computer is closed (this computer is joined to a main computer, or the entrance is switched off).",
            ));
        }
        let addresses = Addresses::new(settings, bound);
        if !addresses.is_outside() {
            return Err(unsupported(
                "This computer has no outside address, so an address that opens from outside cannot be given.",
            ));
        }
        Ok(addresses)
    }

    /// The folder the session `found` (a session of this computer) was
    /// started in, as the engine says: `(its address on this computer, the
    /// folder)`. The refusals, in this order: no start folder, the session
    /// hidden or finished while the engine was asked.
    async fn start_here(call: &Call, found: FoundSession) -> ToolResult<(String, PathBuf)> {
        // The folder the session was started in, as the engine says. The
        // row's own `folder` is where it is now, and a `cd` changes that.
        let terminal = call.engine().get(&found.row.id).await?;
        if !Path::new(&terminal.cwd).is_absolute() {
            return Err(ToolError::new(
                ErrorCode::EngineError,
                "The engine did not say which folder this session was started in.",
            ));
        }
        // The engine took its time: the session may be hidden or finished by now.
        call.session(&found.row.id, Finished::NotFound).await?;
        Ok((found.row.id, PathBuf::from(&terminal.cwd)))
    }

    /// `download`: see the module documentation. The refusals, in this
    /// order: who may ask and where a link can be made at all (nothing is
    /// said about any session before that), then the session, then the file.
    async fn download(&self, call: &Call, input: &Input) -> ToolResult {
        let maker = FileLink::maker_of(call)?;
        let path = input.text("path").ok_or_else(|| invalid("`path` is required for `download`."))?;
        let addresses = self.entrance_of(call)?;
        let found = call.session(input.required_text("id")?, Finished::NotFound).await?;
        if !found.here {
            // A session of a joined computer: the far path, beside this one.
            return self.far_download(call, maker, path, &addresses, &found).await;
        }
        let (session, start) = FileLink::start_here(call, found).await?;

        let wanted = path.to_string();
        let looked = tokio::task::spawn_blocking(move || resolve(&start, &wanted)).await;
        // The session may have been hidden or finished while the file was
        // looked at: nothing of the outcome (not even an error about the
        // file) is told of a session that is out of sight.
        call.session(&session, Finished::NotFound).await?;
        let source =
            looked.map_err(|_| ToolError::new(ErrorCode::Internal, "The file could not be looked at."))??;

        let ticket = secret::new_file_ticket().map_err(|error| {
            ToolError::new(ErrorCode::Internal, format!("tenawa could not make an address: {error}."))
        })?;
        let (name, bytes) = (source.name(), source.size());
        let ends_at = self
            .links
            .make(secret::form_of(&ticket), maker, &session, LinkKind::Download(source), call.now())
            .map_err(too_many_links)?;
        let url = format!("{}?ticket={ticket}", addresses.endpoint(FILE_PATH));
        Ok(json!({"url": url, "name": name, "bytes": bytes, "expires_at": rfc3339(ends_at)}))
    }

    /// `upload`: the refusals are those of `download`, in the same order and
    /// through the same code; then the folder `tenawa-received`, which is
    /// looked at and not created ([`landing`]): a link nobody uses leaves
    /// nothing behind. A session of a joined computer goes to the far path,
    /// beside this one ([`FileLink::far_upload`]).
    async fn upload(&self, call: &Call, input: &Input) -> ToolResult {
        let maker = FileLink::maker_of(call)?;
        let addresses = self.entrance_of(call)?;
        let found = call.session(input.required_text("id")?, Finished::NotFound).await?;
        if !found.here {
            return self.far_upload(call, maker, &addresses, &found).await;
        }
        let (session, start) = FileLink::start_here(call, found).await?;

        let looked = tokio::task::spawn_blocking(move || landing(&start)).await;
        // The session may have been hidden or finished while the folder was
        // looked at: nothing of the outcome (not even an error about the
        // folder) is told of a session that is out of sight.
        call.session(&session, Finished::NotFound).await?;
        let folder = looked
            .map_err(|_| ToolError::new(ErrorCode::Internal, "The folder could not be looked at."))??;

        let (ticket, request) = secret::new_file_ticket()
            .and_then(|ticket| Ok((ticket, secret::new_file_request()?)))
            .map_err(|error| {
                ToolError::new(ErrorCode::Internal, format!("tenawa could not make an address: {error}."))
            })?;
        let ends_at = self
            .links
            .make_upload(
                secret::form_of(&ticket),
                request.clone(),
                maker,
                &session,
                folder.clone(),
                call.now(),
            )
            .map_err(too_many_links)?;
        let url = format!("{}?ticket={ticket}", addresses.endpoint(FILE_PATH));
        Ok(json!({
            "url": url,
            "request": request,
            "folder": folder.to_string_lossy(),
            "expires_at": rfc3339(ends_at),
        }))
    }

    /// `status`: what became of an upload, for the connection that made its
    /// link and for no other. An unknown `request`, another connection's, and
    /// one whose session is out of sight are the one answer.
    pub(super) fn status(&self, call: &Call, input: &Input) -> ToolResult {
        let maker = FileLink::maker_of(call)?;
        let request = input.required_text("request")?;
        let found = self.links.status(request, maker, call.now()).ok_or_else(no_such_upload)?;
        if out_of_sight_in(call.context(), &found.session, found.made_at) {
            return Err(no_such_upload());
        }
        let mut answer = json!({"state": found.state});
        if let Some(received) = found.received {
            answer["path"] = json!(received.path.to_string_lossy());
            answer["name"] = json!(received.name);
            answer["bytes"] = json!(received.bytes);
        }
        Ok(answer)
    }
}

/// The folder an upload into a session started in `start` goes to:
/// `<start>/tenawa-received`, with `start` made canonical (every symbolic
/// link followed). That folder is looked at without following a link: a link
/// or anything that is not a folder by that name refuses the upload, and a
/// folder that is not there is fine (it is created when a file arrives).
///
/// This is a guard against mistakes, not a wall: a folder is where a session
/// was started, and whoever may make links may start a session anywhere.
pub(super) fn landing(start: &Path) -> ToolResult<PathBuf> {
    let start = std::fs::canonicalize(start)
        .map_err(|_| invalid("The folder this session was started in is not there any more."))?;
    let folder = start.join(received_folder_name());
    match std::fs::symlink_metadata(&folder) {
        Ok(meta) if meta.file_type().is_dir() => Ok(folder),
        Ok(_) => Err(invalid(
            "In the folder this session was started in, the name `tenawa-received` belongs to a link or a file, not a folder; nothing can be received into it.",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(folder),
        Err(_) => Err(invalid("The folder for received files could not be looked at.")),
    }
}

/// The file `path` names, for a session started in `start`: `path` is
/// relative to it or a full path. Both are made canonical (every symbolic
/// link followed), and the file must lie inside the folder, be a regular
/// file and be at most [`MAX_FILE_BYTES`] long. Its contents are not looked
/// at.
///
/// This is a guard against mistakes, not a wall: a folder is where a session
/// was started, and whoever may make links may start a session anywhere.
#[cfg(windows)]
pub(super) fn resolve(_start: &Path, _path: &str) -> ToolResult<Source> {
    // Telling that a file is still the file the link was made for needs its
    // identity on the disk; how that is read on Windows is not decided.
    Err(ToolError::unsupported_on_windows("A link to a file"))
}

#[cfg(unix)]
pub(super) fn resolve(start: &Path, path: &str) -> ToolResult<Source> {
    let folder = std::fs::canonicalize(start)
        .map_err(|_| invalid("The folder this session was started in is not there any more."))?;
    // A file that is not there and one that cannot be looked at are the one
    // answer: the two looks below (the real path, and what the file is) are
    // one and the same question to the caller.
    let not_there =
        |_: std::io::Error| invalid("There is no such file in the folder this session was started in.");
    // (A full path replaces the folder in `join`: both kinds of `path` go this way.)
    let file = std::fs::canonicalize(folder.join(path)).map_err(not_there)?;
    if !file.starts_with(&folder) {
        return Err(invalid("That file is outside the folder this session was started in."));
    }
    let meta = std::fs::metadata(&file).map_err(not_there)?;
    if !meta.is_file() {
        return Err(invalid("That is not a regular file."));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(invalid(format!("That file is larger than {} MiB.", MAX_FILE_BYTES / (1024 * 1024))));
    }
    Ok(Source::of(file, &meta))
}
