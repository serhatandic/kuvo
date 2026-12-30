# The desktop app's pieces

Every screen in `gpui/kuvo` is built from the pieces in `gpui/kuvo_ui`, and every colour, size and
spacing comes from its theme. Before drawing anything, find the piece below; if none fits, add or
extend one in kuvo_ui, show it in the gallery (`gpui/gallery`, pictured by its `shots` binary), then
use it. The layers: theme → basic pieces → composed pieces → screens.

## Theme

- `Theme`, `ActiveTheme` (`cx.theme()`): every colour, the type sizes (`TypeSize`, `TextRole`), `space::*`, `radius::*`, shadows, and the contrast floors (`ensure_minimum_contrast`, `APCA_*`).
- Use semantic colours even where the light and dark themes look like opposites. `theme/no_colours.rs` checks the app and the pieces for colour literals and branches on appearance.
- `scaled`: a size that grows with the text size picked.
- `Display`, `.text_display(…)`: type past Title, only where a page sells (Plans' headline, a plan's price); a price gets even-width numerals. `.tabular()` gives any figure compared across cards (a plan's specs) even-width numerals; `.semibold()` is for a small value or label that has to stand out.

## Buttons, fields and choices

- `caption` provides the title bar’s app menu button and the Windows and Linux window controls.
- `Button`: every pressable button, with its label, icon, shortcut, style (primary, ghost, destructive…) and size; `Button::soft` for a round one that stands by itself over a list (Search and + on top of the sidebar); `Button::opens` for one that opens a page; `Button::keeps_focus` for a tool over something being written, so a press leaves the typing where it was; `Button::hanging` for a quiet Back under words, its chevron in line with their edge. `Button::in_place` with `loading` turns where its words were and keeps its width, for a button beside a field or at a row's end.
- `Segmented`, `Segment`: a few choices side by side, one raised.
- `Switch`: a setting that applies at once.
- `Stepper`: a small whole number picked with − and + between a least and a most (how many computers to buy). `.large()` beside a large button.
- `Checkbox`: a choice confirmed later (a form, things to include). Under the pointer its box answers, never its words.
- `OptionCard`, `option_list`, `radio`: choices on cards or in rows, one picked. `.one_line()` keeps cards one height, their words cut and whole under the pointer.
- `Dropdown`: a field that opens a list to pick one value.
- `TextInput` puts a frame around a `TextField`; `.line(AnswerLine)` keeps a line under it for its hint, its wait and what went wrong. `TextField::grouped(4)` holds a code in capitals and groups (XXXX-XXXX-XXXX) as it's typed or pasted; `.in_places(3)` draws each of its letters in a place of its own, where the code is all a screen asks for.
- Use `TextField::multi_line(min, max).markdown()` for Markdown prose. Preview and Write keep the same draft, selection and undo history. Use `.markdown_source()` where the words are read in the same place before and after (a bot's notes), so it needs no Preview. Set `submits_on_enter(false)` where Return adds a line. Keep literal values plain. For passwords and keys use `.masked().without_history()`. For a visible private note use `.secret(false)` to keep the private clipboard behaviour.
- `TextField::inline()`: a text that's changed where it's read, with no frame: it washes under the pointer and the keyboard. Its owner says what's wrong with it in words beside it.
- `TextField::title().centered()`: a name in the middle under a face (New Bot's), its placeholder and caret there too.
- `SearchField`: a field that searches, with its glass and clear button. `.page()` is a page's one field that also takes a pasted link: taller, `.mark()` says what the words turned out to be, and a long link shows both its ends.
- `UnderlineTabs`, `Tab`: a page's tabs on a rule.
- `tabs::tab_preview` frames a browser tab preview or the action to open another tab.

## Rows and lists

- `NavRow`: a sidebar row (an icon or mark, a label, an end), selected, under the keyboard, with a second line (`detail`) where a search or "Needs you" says more. `fold` puts the arrow that folds what's under it in its mark's place (a session's sub-sessions), with a small button's press area; give it while the pointer or the keyboard is on the row, and where no mark rests on an open or unfolded one.
- `SectionHeader`: a sidebar section's header, its actions under the pointer.
- `ListRow`: a page or card row. `status_mark` aligns icons, dots and spinners. Use `wrap_title` for warnings and `end_under_when_narrow` for wide controls. With a form below, `leads` keeps buttons beside the title. Use `.ruled(line)` outside a card, `.value(element)` for a setting, `ListRow::option` for a radio choice and `ListRow::add` for the last row that adds another. Use `.mono_title()` for commands and paths.
- `column_row`, `pressable_column_row`, `column`: a table's row, its first cell taking the room left and fixed-width columns lining up row to row (an account's limits, the Work Queue); `column_row_of`/`pressable_column_row_of` with `ColumnRowHeight::Tall` for a row that leads a group with a mark or a meter (Insights, the Work Queue), `Dense` for a tight line in a tree (the Files tree), and `Large` for a row with a thumbnail (the Library's list). `selectable_column_row` / `selectable_column_row_of` for a list where one row is picked to show more of it (an agent's plans in its usage card, a file in the tree): the selected one keeps its fill. Shown on the gallery's Tables page.
- `summary`: a card that sums up what's behind it (a conversation's Activity). `SummaryLine` is a section on one line: its name, words that already say what's going on, and how many it opens; under the pointer the number gives its place to a chevron or to an action on all of them. `SummaryEntry` is one of what it holds, one line under its section or `.listed()` over two; its action takes its value's place. `SummaryQuestion` asks in an entry's place. `SummaryHeader` leads a list opened in the card's place, with its way back. None changes height under the pointer. `Voice` says which words wait on the person or failed. Shown on the gallery's Rows page.
- `TextRow`: words in a row that never spill out of it (truncated or wrapped).
- `card_piece`, `card_hairline`, `CardCorners`: a card drawn a row at a time, in a long list.
- `PickerItem`, `PickerList`: choices in a popover, searched and walked by the keyboard (and a mention list). The window's one search is a `PickerList::roomy` with a `SearchField::roomy`: taller rows with a face before each, what was typed bold (`PickerItem::found`), rows said to a screen reader (`PickerList::spoken`). A picker with columns uses `picker_header` for each title, its search with `SearchField::header`, so their lines are one. A list that can have hundreds is drawn as it scrolls (`PickerList::rows`, its headings `PickerItem::heading`, kept at its top with `PickerList::headings`), stays as tall as it opened (`PickerList::height`), and keeps what’s always there, like making a new one, in view under it (`PickerList::under`).
- `PickerRefresh`: reads a picker's list again, at the end of its search (`SearchField::trailing`). When it was last checked is in its tooltip; it turns and says "Checking…" beside it while it's under way, then "Nothing new" for a moment.
- `PickerLine`: the line at a picker's foot, only for something the person can act on (a new version, a failure), with at most one thing to do. One height in every state, taken from the list, so the picker doesn't move. Under the window's search it's a quiet note that wraps (`PickerLine::note`).
- `ListHeader`: a group's heading over its card or rows. `mark` is whose they all are, once, instead of on each row. `.ruled(first)` over ruled rows, which keep their own room.
- `Empty`: what's there when there's nothing, or it can't be done here. `.page()` for a whole page or tab that has nothing yet. Use `Empty::reason` under an unavailable control, with the info icon in a list row.
- `Card`: a card of parts under its header. `.featured` for the one to look at first among cards side by side; `.raised` for a plain card lifted on the lighter surface with no border or glow beside a plain card; `.fills` so cards side by side end on one line; `.band(…)` for a slim tinted band across the top saying what holds for that card alone ("New", "Recommended" at its end), solid on a featured card.
- `AskFrame`: a question and its record once answered. Use `AskLead` for who asks and `waits` only when work has stopped for the answer. Give the asker’s own words to `reason`, apart from the card’s `line`: two quiet lines at most, all of them on hover. Reserve the lock for Vault requests. Show the facts (`AskFact`, `AskRow`) and choices (`AskOption`) above the actions. `most_height` lets long text scroll while answers stay visible. Put failures in `failed`, with technical details on hover. An answered card loses `lifted`. `AskFold` is its collapsed row on `OnBox`. See Rows in the gallery.
- `WorkCard`: a piece of work one can see into: who's on it, a small picture of it (`work_card::files`, `commits`, `folders`, `change`, `tries`…), and how it stands (`Standing`). It has no frame of its own, so one on its way somewhere can have another shape at each moment; `JobCard` is one at rest that's done with a press anywhere on it. `.one_line()` in a small window. `QuestionCard` shows an example question and its answers. These belong only in the opening sequence.
- `PlanTile`: a plan someone may pay for, signed in to with a press anywhere on it; it stays where it is while something goes on in it. `PlanTile::waiting` keeps the place of one whose name isn’t known yet. `PlanChip`: the small one for a maker whose plan comes with a key.
- `OnBox`: the one block on a message box, as wide as it, for every line that stands there: the folded question, what an imported bot still needs, and the messages that wait, with a usage limit's line. Each is a row of it (`on_box::row`, `on_box::END` for the icon at its end), never a block of its own. What takes more than a line is a card above it, with a gap.
- `Divider` draws a 1 px line. Use `Divider::popover()` between padded popover rows, `Divider::horizontal()` when the parent already supplies the padding, and `Divider::row_edge(side)` at the top or bottom of a fixed row. A `Card` aligns its own dividers. Use `.flush_with_inset(side)` when its parts supply their own nonstandard padding.

## Popovers, menus and dialogs

- Use `PopoverCard` or `Raised::popover_content` for plain content and forms. For a menu or card of rows use `Raised::popover_surface`. It leaves `popover::CARD_INSET` (4 px) around the rows. Give headings and row contents `popover::ROW_SIDE` (8 px) on each side so they line up with plain content at 12 px. Keep any gap to a hover trigger outside the surface.
- `Popover`, `anchor::place`: where a popover opens beside its trigger. `anchor::most_height` is the tallest one can be and stay inside the window: cap one whose list scrolls at it.
- `PopoverMenu`, `Menu`, `MenuEntry`: a menu from a button, or with `PopoverMenu::row` from a whole row of a card; `ContextMenuArea` from a right-click, or the menu key on what has the keyboard.
- `tab_order`: Tab and Shift-Tab. They stay in the popover or sheet that’s open; `Popover` and the app’s `overlay` see to it, and anything else that covers the window tracks a `tab_order::layer`.
- `HoverCard`, `HoverPopover`: richer than a tooltip, after the pointer rests.
- `Tooltip`: a short label after the pointer rests, with a shortcut, or (`detail`) a few more words under it where what's pointed at says neither (a pinned face).
- `Modal`: a dialog's frame (title, body that scrolls, buttons). It takes its title as it's made, so a dialog is named while it's still reading and when it couldn't be read. Give it what it will hold and `.unread(LoadingLabel or CouldntLoad)` meanwhile: it has its height from the start. With buttons, its Cancel (Close, Done) is the one way to close it; only a dialog without any has an ×. Escape and a click outside are the asker's.
- `Toast`: what was just done, over the foot of its view, with Undo. For what needs no asking first because it can be taken back; take it away after `TOAST_STAYS`. What went wrong is a `Notice` where it happened, never a toast.
- `ConfirmDialog`: a question before something goes ahead; `InlineConfirm` asks it in place in a narrow panel.

## Marks and small pieces

- `Icon`, `IconName`, `IconSize`; `Mark`: a provider's or service's logo, the one way it's drawn.
- `StatusDot`, `status_dot`: a state that's still going. What's at work, waits on you or is new takes its colour, size and words from the app's `dots.rs` (green, amber, blue), never picked on a screen.
- `sight::matched`: a logo beside bots’ faces, as large by eye as a bot of that size: measured from its picture, so a new one needs nothing. `sight::outline` goes under one that lies over another face; `sight::reads` says whether it can be told among small faces. Shown on the gallery’s Icons page.
- `StatusMark`: how one thing ended, a check or a cross on a tint (a bot brought in, a failed one).
- `point`: a point an offer makes (a plan, a way to add a computer), a small check before its words.
- `spinner`, `turning`: Kuvo itself is busy (loading, saving). They turn without drawing the window again: never spin an icon with `with_animation`, which draws it at every frame. An agent at work has the green dot, which stays still.
- `Meter` shows how full something is, as a bar or in steps. Use `Meter::unknown()` until a reading arrives.
- `UsageTrack` is the one row a usage card draws for every limit: its name, what it says beside it, the share used (a dash when that isn't known) and the bar under them, always the same height. Give it a `limits::LimitSlider` where a pause can be set.
- `limits::LimitSlider` is a bar with a limit to drag over a measured value: a thin mark where one is set, a round handle under the pointer or the keyboard. Its owner says the limit in words while it's pointed at or dragged.
- Use `limits::provider_stack` for the overlapping provider marks on a group of subagents.
- `ring`: a share as a ring.
- `WorkingLine`: the one line under a conversation while its agent works, in every kind of chat: the bot's face or the `Worker`'s provider logo, what it does in two or three grey words (`LineWords`), and in a session its steps (`StepCount`). `several` puts faces over each other for a group chat where more than one works, and `LineWords::of` a name before the words. It stays one row of one height. A soft light passes over the words while the agent works; what needs you is bright and still, and silence is still. With `on` a `LineStage`, laid over the chat, only the line is drawn as it moves, never the chat. Pointed at, it says why it works and for how long. Words and pace are the box's (`activity.line`). A finished turn leaves only its `StepCount`. Pressed, the steps open right above the line, which stays where it is (`ChatListState::hold`); the reply over them isn't rearranged.
- `MessageFace::beside` and `bot_message_inset` put a bot’s face beside its first line, with the words in line with the `WorkingLine`. `MessageActions` reserves room for Copy, Quote and the time under a message, even when hidden. The row shows on hover, on keyboard focus and under the last answer. `MessageFace::large()` is the face over its name in an empty chat.
- `FaceStage`: where bots' faces act what happens to them, laid over a view as `LineStage` is: only the faces are drawn as they move, never the view. A `StagedFace` (and `MessageFace::on`) stands on it by its key. `play` does a `Moment` once (`Heard`, `Done`, `Failed`…), `attend` turns its eyes to something for as long as that lasts (`Attention`), and with `plays_along` it looks at the pointer and winks when pressed. All movements are in `bot::motion::acts`, for the working line, the chat and the sidebar alike: each means one thing, so use the one that says it and make no other. The gallery's Small Pieces page shows them all.
- `PlaceLine`: what a bot has a part in elsewhere (a group chat), in one line where that began: a mark, its name and what goes on there now (none while that isn't known), and an `OpensMark`. It's pressed anywhere and opens that place; its words change where it stands.
- `ChangedLine`: what an agent changed at once, in one line: what, in a few words how (none where it isn't said), and its `WayBack` (`Undo`, `Undone` or none). Pressed anywhere else it opens what changed; `failed` says under it why it couldn't be taken back.
- `Disclosure`: the chevron of something that folds. A row or line that folds has it at its end, after its words, as `vertical()` (⌄ folded, ⌃ open), never before its title; a line that opens a list above itself (`StepCount`), as `above()` (› folded, ⌃ open); a `ListRow` that folds gets it from `toggle`. Only a tree (the sidebar's projects and sessions, files) leads with it.
- `OpensMark`: › after a row, link or crumb that opens a page.
- `bot::paint_bot`: a bot in flat colour or in a material (`bot::Wears`). A material's picture is kept while it's on screen and shared by copies of one size; `bot::Pace` says whether another frame follows.
- `bot::swatch`, `bot::swatch_rows`: a bot's colour to pick, and all of them in one row or in even ones, never one left alone.
- `bot::Gaze`: where a bot up close looks while something goes on around it; in the app, `bot_face::look`.
- `PinnedFaces`: where faces stand on top of the sidebar: three equal places across, as far apart as two rows, the first beginning and the third ending where a row does, so a selected or hovered one has a row’s edges. `place` puts one there: in the middle while it stands there alone, moving once as another comes or goes.
- `PinnedFace`: a bot or a group chat pinned there: a face three fifths as wide as its place (68 px at most) with its mark cut out of its lower right corner, and its name on up to two lines, with a line for how far a move has got along its lower edge. `pin_place` is where a dragged one gets pinned. `narrow_face`: the same in the narrow sidebar, 32 px, without a name. `face_mark`: the mark on its disc by itself, for a face that’s drawn over its row (the sidebar’s live ones), as far past it as `pinned_mark_out` and `NARROW_MARK_OUT` say.
- `bot_row`: a bot or a group chat in the sidebar, reached with the keyboard too, a 40 px face (a group chat’s leader with up to three others) and its two lines. `bot_lines` lays those out: the name with a computer or a time beside it, and under them the subtitle with the status mark at its end.
- `Avatar`, `AvatarFrame`: someone or something with no face of its own; the frame that holds a face (`AvatarFrame::tile` for one that holds an icon). Bot faces are in `bot`.
- `Chip`: a short tag (filter, status, label, a file in the composer); one of someone's own words is `shrinks()` in a `ListRow`'s `title_extra_shrinks`, so a narrow window cuts it; `FilterChip` filters a list.
- `QuoteChip`: what's quoted in a message being written, above its field.
- `count_badge`: a count in a pill.
- `status_words`: a status line where only what waits on you is coloured.
- `words_action`: one thing to do at the end of a line of words, as words of that line (who changed a setting and what it was, then Undo).
- `KeyCap`, `Keystrokes`: keys and shortcuts as caps. `KeyButton`: a key's cap that can be pressed too, for what the key does right here (Tab in the message box).
- `PathLine`, `middle_cut`: a path on one line, cut in its middle; `middle_cut_to_fit` cuts a name once to the width it has (a tile's caption).
- `EndKept`: a name said "plan · login" on one line, its first part cut before the rest (an account beside its agent's mark); `PickerItem::end_kept` for a picker's.
- `picture`: a picture people bring (pasted, sent, an agent's, the Library's, a file's preview), never GPUI's `img`: it gives its memory back once off screen and over the budget, and shows a quiet tile while it's decoded again. `img` is only for the app's own marks and icons.
- `ViewerPill`: the picture viewer's pills.
- `FileCard`: one file as a card.

## Motion

Give the appearing item a stable ID. Apply entry motion to its inner card so the outer anchor stays put.

- `stage`: things put at exact places and part of the way in as time passes (`Place`, `ramp`, `comes`, `shows`, `crosses`, `arrives`), for a screen that tells something once: the app's first minutes. What answers a press or repeats moves with `motion`.

## Scrolling

- `.sideways()` (`ScrollsSideways`): what scrolls sideways where something around it scrolls up and down: code, tables, a row of tabs. Use it instead of gpui's `overflow_x_scroll`. A trackpad gesture then moves only one of the two, the way it began. `.with_wheel()` lets a plain mouse wheel move it too.
- `ScrollFade`: a fade over an edge that's cut short.

## States

- `LoadingRows`: a list being read, as its rows' still shapes. Give it the list's `RowShape` (tile, lines, spacing, the control at the end) and as many as it had last time; the real rows take their places and nothing moves.
- `LoadingText`: a text being read, as its lines' still shapes, where it will be.
- `LoadingWords`: a few words in a row that are still being worked out (a size being measured), as their still shape.
- `long_list::LongList`: rows in something that scrolls, of any height and in the thousands, drawing only those near what shows. `is_near_end` says when to read on.
- `LoadingLabel`: quiet progress for anything else being read.
- `CouldntLoad`: what couldn't be read, why, and Try Again. In a list's place use `.like_rows(shape)` with the same `RowShape`: one row like the list's own, its button turning in its place. Leave out Try Again only where it goes on by itself, and say so.
- `PageLine`: the line under a page's title, always there: what the page is for, or in the same place what's late (`.late`), with Try Again only where trying now could help.
- `AnswerLine`: what came of a press, said where it was made: under a field (`TextInput::line`), under a search in a page (on its own), or over a dialog's buttons (`Modal::footer_top`). It keeps its height with nothing to say. `Wrong` only where what was typed has to change; a limit or a dropped connection is `Waiting` or `Failed`.
- `Notice`, `NoticeSlot`: a notice in a page or over a conversation's composer. In the bell, use `Notice::listed` with `.at` for time and `.mark` for a coding agent’s icon; `.wraps` where its line says why something failed, so it’s never cut, and on a `.callout` whose buttons go under its words in a narrow window.

## Content

- `Markdown`: a message's text, drawn. Its words are set in `TextRole::Reading` (14 on 22 px lines), its headings 17, 15 and 14; anything else read at length uses the same roles. Your own message sits on `colors.bubble`. For links of the app's own (from one note to another), parse with `parse_with` and give `.on_link`.
- `CopyButton`: copies a text and says Copied for two seconds: an icon, with its word, or a link in a line of words.
- `CodeBlock`: code, highlighted, numbered where asked, scrolling sideways.
- `OutputWell`: a command's output in a sunken well.
- `DiffView`: a file's changes. `.prose()` for words rather than code: lines wrap, with no line numbers.
- `ChatListState`, `chat_list`: a conversation's list of messages, following its end. What a line in it opens under itself is drawn in an `Opened` (`ChatListState::open_under`): it comes into view as it opens and grows, until it's scrolled away.
- `button::line_focus`: how a line of words that's pressed looks with the keyboard on it (an accent edge inside, the hover wash). `focus_ring` is for what has its own fill: it shows through anything else.
- `SelectableText`, `SelectionArea`: text that can be selected and copied across rows; `selection::name_chip` draws a file's name in sent words as the composer drew it.
- `backdrop`: the dotted backdrop.
