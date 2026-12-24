use std::rc::Rc;

use gpui::{AnyElement, App, Context, IntoElement, ParentElement, Styled, Window, div};
use kuvo_ui::{
    ActiveTheme, StyledType, TypeSize,
    code_block::{CodeBlock, CopyButton},
    output::{DiffView, OutputWell, Shape, parse_patch},
    theme::space,
};

use crate::{Gallery, page as frame, section};

const RUST: &str = r#"/// Keeps what the person typed when sign-up fails.
pub fn on_error(form: &mut Form, error: ApiError) -> Result<(), Error> {
    if error.status == 409 {
        form.field("email").set_error("This email already has an account");
        return Ok(()); // nothing is reset
    }
    let retries = 3;
    Err(Error::Network { retries, message: error.message.clone() })
}"#;

const TS: &str = r#"export async function signUp(form: SignUpForm): Promise<Result> {
  const response = await api.post("/accounts", form.values());
  if (response.status === 409) {
    form.setError("email", "This email already has an account");
    return { ok: false };
  }
  form.reset();
  return { ok: true, id: response.body.id };
}"#;

const JSON: &str = r#"{
  "name": "research-bot",
  "model": "claude-opus-5-5",
  "schedule": { "every": "1d", "at": "07:00" },
  "allowed": ["browse", "files"],
  "budget": 12.5
}"#;

const PYTHON: &str = r#"def summarize(sessions, limit=5):
    """The longest-running sessions first."""
    ranked = sorted(sessions, key=lambda s: s.duration, reverse=True)
    return [s.title for s in ranked[:limit]]"#;

const OUTPUT: &str = "\
   Compiling kuvo_ui v0.1.0 (/Users/sam/Projects/kuvo/gpui/kuvo_ui)
   Compiling kuvo v0.1.0 (/Users/sam/Projects/kuvo/gpui/kuvo)
    Finished `test` profile [unoptimized] target(s) in 12.48s
     Running unittests src/lib.rs (target/debug/deps/kuvo-1a2b3c4d5e6f7a8b)

running 148 tests
test library::tests::as_many_tiles_fit_a_row_as_its_width_takes ... ok
test library::tests::a_tab_and_a_source_narrow_what_the_box_is_asked ... ok
test queue::tests::a_status_chip_is_on_while_it_narrows ... ok
test queue::tests::a_chip_counts_what_the_box_counted ... ok
test parts::tests::a_file_pasted_into_a_message_is_kept ... ok
test parts::tests::a_quote_keeps_its_reply ... ok
test paths::tests::a_long_path_is_cut_in_its_middle ... ok
test rows::tests::a_tall_row_leads_its_group ... ok
test rows::tests::a_selected_row_keeps_its_fill ... ok
test rows::tests::a_dense_row_is_twenty_six_high ... ok
test theme::tests::every_colour_comes_from_the_palette ... ok
test theme::tests::text_keeps_its_contrast ... ok

test result: ok. 148 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.31s";

const PATCH: &str = "\
@@ -1,4 +1,5 @@
 fn validate(email: &str) -> bool {
-    email.contains('@')
+    let at = email.find('@');
+    at.is_some_and(|at| at > 0 && at + 1 < email.len())
 }
@@ -18,2 +19,4 @@
 fn sign_up(form: &mut Form) {
-    validate(&form.email);
+    let ok = validate(&form.email);
+    if !ok { form.error(\"email\"); }
+    form.send();
 }";

pub fn page(_window: &mut Window, cx: &mut Context<Gallery>) -> AnyElement {
    frame(
        "Code blocks",
        "Highlighted with tree-sitter's grammars in the theme's syntax colours. Line numbers where they help, Copy on every block, and long lines scroll rather than wrap. A command's output and a file's changes sit in sunken wells and fold long runs.",
        vec![
            section("With line numbers (a file, a diff)", numbered(cx), cx),
            section("In a message: no numbers; the Copy button after a click", in_messages(cx), cx),
            section("Copying something by itself", copying(), cx),
            section("A command's output, and a file's changes", output_and_diff(cx), cx),
        ],
        cx,
    )
}

fn label(words: &'static str, cx: &App) -> impl IntoElement {
    div().text_ui(TypeSize::Caption).text_color(cx.theme().colors.text_faint).child(words)
}

fn copying() -> impl IntoElement {
    let command = "curl -fsSL https://kuvo.run/install.sh | sh -s -- --server";
    div()
        .flex()
        .items_center()
        .gap(space::S6)
        .child(CopyButton::new("copy-icon", command))
        .child(CopyButton::new("copy-icon-done", command).shown_copied(true))
        .child(CopyButton::new("copy-worded", command).worded())
        .child(CopyButton::new("copy-link", command).link("Copy the link to get Kuvo"))
        .child(CopyButton::new("copy-link-done", command).link("Copy the link to get Kuvo").shown_copied(true))
}

fn output_and_diff(cx: &App) -> impl IntoElement {
    let patch = Rc::new(parse_patch(PATCH));
    div()
        .flex()
        .gap(space::S6)
        .items_start()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(space::S2)
                .flex_1()
                .min_w_0()
                .child(label("A command's output, folded to its first lines", cx))
                .child(
                    OutputWell::new("cb-well-folded", OUTPUT)
                        .command("cargo test -p kuvo --lib")
                        .on_toggle(|_, _| {}),
                )
                .child(div().pt(space::S2).child(label("Its last lines, with how many came before", cx)))
                .child(
                    OutputWell::new("cb-well-tail", OUTPUT)
                        .shape(Shape::Tail)
                        .command("cargo test -p kuvo --lib")
                        .on_toggle(|_, _| {}),
                )
                .child(div().pt(space::S2).child(label("Shown whole", cx)))
                .child(OutputWell::new("cb-well-whole", "Compiling kuvo_ui v0.1.0\nFinished in 2.1s").whole(true))
                .child(div().pt(space::S2).child(label("Nothing printed", cx)))
                .child(OutputWell::new("cb-well-empty", "")),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(space::S2)
                .flex_1()
                .min_w_0()
                .child(label("A file's changes: its name, the counts and its lines in colour", cx))
                .child(
                    DiffView::new("cb-diff", patch.clone())
                        .title("src/signup.rs")
                        .counts(4, 2)
                        .language("rust"),
                )
                .child(div().pt(space::S2).child(label("Flush with the view it's in (a Changes tab)", cx)))
                .child(
                    DiffView::new("cb-diff-flush", patch)
                        .title("src/signup.rs")
                        .counts(4, 2)
                        .language("rust")
                        .flush(),
                ),
        )
}

fn numbered(_cx: &App) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(space::S4)
        .child(CodeBlock::new("cb-rust", RUST).language("rust").line_numbers(true))
        .child(CodeBlock::new("cb-ts", TS).language("typescript").line_numbers(true))
}

fn in_messages(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    div()
        .flex()
        .gap(space::S4)
        .items_start()
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(space::S3)
                .child(CodeBlock::new("cb-json", JSON).language("json").shown_copied())
                .child(CodeBlock::new("cb-sh", "bun test web/src/signup --watch").language("bash"))
                .child(
                    div()
                        .text_ui(TypeSize::Caption)
                        .text_color(c.text_faint)
                        .child("Compact, for a one-line command:"),
                )
                .child(CodeBlock::new("cb-compact", "git switch -c fix/sign-up-form").language("sh").compact()),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(space::S3)
                .child(CodeBlock::new("cb-py", PYTHON).language("python"))
                .child(
                    div()
                        .text_ui(TypeSize::Caption)
                        .text_color(c.text_faint)
                        .child("Unknown languages are shown plain:"),
                )
                .child(CodeBlock::new("cb-plain", "Error: listen EADDRINUSE: address already in use :::4096").language("log")),
        )
}
