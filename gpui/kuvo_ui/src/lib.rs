//! Kuvo's building blocks, drawn with GPUI.
//!
//! Each module is one block. They read their look from [`theme`] and nothing else, and hold
//! no product logic: the box decides, these draw.

pub mod anchor;
pub mod answer;
pub mod backdrop;
pub mod bot;
pub mod bot_message;
pub mod button;
pub mod card;
pub mod caption;
pub mod chat_list;
pub mod code_block;
pub mod dialog;
pub mod divider;
pub mod dropdown;
pub mod file_card;
pub mod group;
pub mod icon;
pub mod input;
pub mod keys;
pub mod links;
pub mod limits;
pub mod loading_rows;
pub mod long_list;
pub mod marks;
pub mod markdown;
pub mod menu;
pub mod motion;
pub mod notice;
pub mod on_box;
pub mod option_card;
pub mod page_line;
#[cfg(test)]
mod motion_tests;
pub mod output;
pub mod path;
pub mod picture;
pub mod picker;
pub mod picker_line;
pub mod plan_tile;
pub mod popover;
pub mod ask;
pub mod row;
pub mod segmented;
pub mod selection;
pub mod sideways;
pub mod sight;
pub mod small;
pub mod stage;
pub mod state;
pub mod stepper;
pub mod summary;
pub mod tab_order;
pub mod tabs;
pub mod text_field;
pub mod theme;
pub mod toast;
pub mod viewer;
pub mod work_card;
pub mod working_line;
#[cfg(test)]
mod titles;
#[cfg(test)]
mod dialog_titles;

pub use answer::{AnswerKind, AnswerLine};
pub use dialog::{ConfirmDialog, InlineConfirm, Modal, ModalWidth};
pub use dropdown::{Dropdown, DropdownStyle};
pub use picker::{PickerItem, PickerList};
pub use picker_line::{LineTone, PickerLine, PickerRefresh};
pub use plan_tile::{PlanChip, PlanTile};
pub use popover::{PopoverCard, Raised};
pub use sideways::{ScrollsSideways, Sideways};
pub use card::Card;
pub use on_box::OnBox;
pub use ask::{AskFact, AskFold, AskFrame, AskLead, AskOption, AskRow, AskText, FactIcon};
pub use divider::Divider;
pub use bot_message::{ChangedLine, MessageActions, MessageFace, PlaceLine, WayBack, bot_message_inset};
pub use button::{Button, ButtonSize, ButtonStyle, Leads, ShownState};
pub use group::{Empty, ListHeader};
pub use icon::{Assets, Icon, IconName, IconSize};
pub use input::{SearchField, SearchStyle, TextInput};
pub use option_card::{OptionCard, OptionMark, option_list};
pub use notice::{Notice, NoticeSlot, Said, Tone};
pub use segmented::{Segment, Segmented, SegmentedSize};
pub use row::{ColumnAlign, ColumnRowHeight, ListRow, NavRow, column, column_row, column_row_of, pressable_column_row, pressable_column_row_of, selectable_column_row, selectable_column_row_of, RowSpacing, SectionHeader, TextRow, TextRowMode};
pub use marks::{Avatar, AvatarFrame, AvatarSize, Disclosure, DotSize, FadeEdge, Meter, OpensMark, ScrollFade, StatusDot, StatusKind, StatusMark, status_dot};
pub use loading_rows::{LoadingRows, LoadingText, LoadingWords, RowShape};
pub use page_line::PageLine;
pub use keys::{KeyButton, KeyCap, Keystrokes};
pub use file_card::FileCard;
pub use viewer::ViewerPill;
pub use work_card::{JobCard, QuestionCard, Standing, WorkCard};
pub use working_line::{LineStage, LineWords, StepCount, Worker, WorkingLine, working_line_height};
pub use path::{EndKept, PathLine, middle_cut, middle_cut_to_fit};
pub use picture::{PictureSource, Pictures, picture};
pub use small::{Chip, ChipTone, LoadingLabel, QuoteChip};
pub use tabs::{Tab, UnderlineTabs};
pub use state::CouldntLoad;
pub use stepper::Stepper;
pub use toast::{TOAST_STAYS, Toast};
pub use text_field::{Pasted, TextField, TextFieldEvent};
pub use theme::{ActiveTheme, Appearance, Display, StyledType, TextRole, TextSize, Theme, ThemePicks, TypeSize};

/// Binds the keys the blocks use (text editing, menus). Call once at start-up.
pub fn bind_keys(cx: &mut gpui::App) {
    text_field::bind_keys(cx);
    menu::bind_keys(cx);
    selection::bind_keys(cx);
}
