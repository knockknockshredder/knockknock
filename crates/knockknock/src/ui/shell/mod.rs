// One module, one responsibility: closing the window without interrupting a
// running deletion, and the texts that appear outside the window.

pub(crate) mod closing;
pub(crate) mod copy;
mod icon;
pub(crate) mod notify;
pub(crate) mod tray;
