//! `whats_new`: the alerts a chat app fetches, since nothing can wake it.

use crate::computers::store_failure;
use crate::{BoxFuture, Call, Input, InputSpec, Kind, Receipt, Sight, Tool};
use serde_json::json;
use std::collections::BTreeSet;
use tenawa_core::ToolResult;

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: i64 = 200;

pub(crate) struct WhatsNew;

impl Tool for WhatsNew {
    fn name(&self) -> &'static str {
        "whats_new"
    }

    fn about(&self) -> &'static str {
        "Fetch alerts: with a cursor the ones after it, oldest first; without one the newest of the last 24 hours. Pass the returned cursor next time. An alert of a computer that could not be reached when it was due comes first in a later answer, so its seq can be below your cursor."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new()
            .optional("cursor", Kind::integer(0, i64::MAX), "The cursor a previous call returned.")
            .optional("limit", Kind::integer(1, MAX_LIMIT), "At most this many alerts (default 50).")
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            // The alerts are the main computer's: a joined computer asks it.
            if let Some(answer) = call.on_main(input.to_json()).await {
                return answer;
            }
            let store = call.store();
            let limit =
                input.integer("limit").and_then(|limit| usize::try_from(limit).ok()).unwrap_or(DEFAULT_LIMIT);
            let after = input.integer("cursor").and_then(|cursor| u64::try_from(cursor).ok());
            // What there is to look at: what follows the cursor, or the
            // newest of the last 24 hours. `start` is the cursor when none
            // of it was looked at, `end` when all of it was.
            let window = match after {
                Some(cursor) => store.alerts_after(cursor, limit).map(|alerts| {
                    let end = alerts.last().map_or(cursor, |alert| alert.seq);
                    (alerts, cursor, end)
                }),
                // One read of the ledger gives both the alerts and the number
                // the cursor ends at: an alert written a moment later is after
                // that cursor, never before it and skipped.
                None => store.recent_alerts(call.now(), limit).map(|recent| {
                    let end = recent.last_seq;
                    let start = recent.alerts.first().map_or(end, |alert| alert.seq.saturating_sub(1));
                    (recent.alerts, start, end)
                }),
            };
            let (alerts, start, end) = window.map_err(|error| store_failure(&error))?;
            // An inside caller is never withheld anything.
            if call.caller().is_inside() {
                return Ok(json!({"alerts": alerts, "cursor": end}));
            }

            let hidden = call.hidden().await?;
            let (caller, withheld) = (call.caller(), call.context().withheld());
            let existing = store.connections().map_err(|error| store_failure(&error))?;
            // Everything that can fail is behind us: only now is anything
            // taken out of what is remembered.
            // Only a connection that still exists is remembered anything for.
            withheld.keep_only(&existing.into_iter().map(|connection| connection.id).collect());
            // First what could not be shown earlier and can be judged now.
            let mut shown = withheld.settle(caller, limit, |alert| hidden.sight_of(alert));
            // They are out of the memory now. The receipt owns them until the
            // entrance says that the answer was given; dropped without that,
            // it puts them back. (Nothing between `settle` and here can
            // fail or wait.)
            call.hand_out(Receipt::holding(
                call.context().this_computer().clone(),
                caller.clone(),
                shown.clone(),
            ));
            let returned: BTreeSet<u64> = shown.iter().map(|alert| alert.seq).collect();
            // Then what there is to look at, for as much room as is left.
            // The cursor never passes an alert that was neither returned,
            // nor judged hidden, nor remembered: it stops before the
            // first one there is no room to look at.
            let mut cursor = start;
            let mut looked_at_all = true;
            for alert in alerts {
                let seq = alert.seq;
                if !returned.contains(&seq) {
                    if shown.len() >= limit {
                        looked_at_all = false;
                        break;
                    }
                    match hidden.sight_of(&alert) {
                        Sight::Shown => shown.push(alert),
                        Sight::Hidden => {}
                        // Nobody can tell right now: not shown, and remembered for the connection (within the bound of
                        // that memory) instead of lost.
                        Sight::CannotTell => withheld.remember(caller, alert),
                    }
                }
                cursor = seq;
            }
            if looked_at_all {
                cursor = end;
            }
            Ok(json!({"alerts": shown, "cursor": cursor}))
        })
    }
}
