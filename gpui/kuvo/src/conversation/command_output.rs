//! One output subscription per unfolded step, in the conversation and the
//! subagent tab. Only the entries being drawn receive a copy of the text.
use super::*;

struct Output {
    call: String,
    text: String,
    _read: Task<()>,
}

#[derive(Default)]
pub(crate) struct Outputs(HashMap<Fold, Output>);

impl Outputs {
    pub(crate) fn clear(&mut self, entries: &mut [Entry]) {
        for (fold, output) in self.0.drain() {
            for entry in &mut *entries {
                entry.draw_output(&fold, &output.call, None);
            }
        }
    }

    pub(crate) fn update(&mut self, entries: &mut [Entry], fold: &Fold, text: String) {
        if let Some(output) = self.0.get_mut(fold) {
            output.text = text;
            for entry in entries {
                entry.draw_output(fold, &output.call, Some(&output.text));
            }
        }
    }

    pub(crate) fn show<V: 'static>(
        &mut self,
        client: &BoxClient,
        session: &str,
        open: &HashSet<Fold>,
        entries: &mut [Entry],
        cx: &mut Context<V>,
        redraw: fn(&mut V, &Fold, String),
    ) {
        let mut wanted = HashMap::new();
        for fold in open {
            let Fold::Step(row, n) = fold else { continue };
            for entry in &*entries {
                let Entry::Steps { items, .. } = entry else {
                    continue;
                };
                let Some(at) = items
                    .iter()
                    .position(|(step, slot)| step.id == *row && slot == n)
                else {
                    continue;
                };
                if !entry.has_line(at) {
                    break;
                }
                if let Content::Tool {
                    id, name, state, ..
                } = &items[at].0.content[*n]
                    && matches!(name.as_str(), "shell" | "bash")
                    && state["metadata"]["outputDeferred"] == true
                {
                    wanted.insert(fold.clone(), id.clone());
                }
                break;
            }
        }
        self.0.retain(|fold, output| {
            if wanted.get(fold) == Some(&output.call) {
                return true;
            }
            for entry in &mut *entries {
                entry.draw_output(fold, &output.call, None);
            }
            false
        });
        for (fold, call) in wanted {
            let output = self.0.entry(fold.clone()).or_insert_with(|| {
                let feed = client.follow_step_output(session, fold.step(), &call);
                let key = fold.clone();
                let read = cx.spawn(async move |view, cx| {
                    while let Ok(value) = feed.updates().recv().await {
                        let (text, done) = match value {
                            Followed::Now(value) => value,
                            Followed::Failed(error) => (
                                format!(
                                    "Couldn’t read the output. {}",
                                    kuvo_box::accounts::said(&error)
                                ),
                                true,
                            ),
                        };
                        let updated = view.update(cx, |view, cx| {
                            redraw(view, &key, text);
                            cx.notify();
                        });
                        if done || updated.is_err() {
                            break;
                        }
                    }
                });
                Output {
                    call,
                    text: "Loading output…".into(),
                    _read: read,
                }
            });
            for entry in &mut *entries {
                entry.draw_output(&fold, &output.call, Some(&output.text));
            }
        }
    }
}

impl ConversationView {
    /// No output is followed any more, nor drawn.
    pub(super) fn clear_outputs(&mut self) {
        self.outputs.clear(&mut self.entries);
        if let Some(search) = &mut self.search {
            search.rows_changed();
        }
    }

    pub(super) fn follow_outputs(&mut self, cx: &mut Context<Self>) {
        if self.paused || !self.live || self.hide.is_some() {
            return;
        }
        self.outputs.show(
            &self.client,
            &self.session,
            &self.open,
            &mut self.entries,
            cx,
            |view, key, text| {
                view.outputs.update(&mut view.entries, key, text);
                view.fold_changed(key);
            },
        );
    }
}
