#[derive(Clone, Eq, PartialEq)]
pub(super) struct Address(String);

impl Address {
    pub(super) fn read(text: &str) -> Result<Self, &'static str> {
        let text = text.trim_matches([' ', '\t']);
        if let Some(problem) = kuvo_os::ssh_address::problem(text) {
            return Err(problem);
        }
        Ok(Self(text.into()))
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}
