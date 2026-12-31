//! The two ends of a helper's standard streams.

use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;

use knockknock_engine::elevated::GREETING;

use super::Channel;

/// Reads from `from_helper` and writes to `to_helper`. SIGPIPE is ignored in a
/// Rust program, so writing to a helper that is gone is an error.
pub(super) fn channel(from_helper: OwnedFd, to_helper: OwnedFd) -> Channel {
    Channel {
        reader: Box::new(File::from(from_helper)),
        writer: Box::new(File::from(to_helper)),
    }
}

/// Whether the helper says that it runs. It ends without that when the prompt
/// is declined or the program does not start.
pub(super) fn greeted(channel: &mut Channel) -> bool {
    let mut greeting = [0; GREETING.len()];
    channel.reader.read_exact(&mut greeting).is_ok() && greeting == GREETING
}

#[cfg(test)]
mod tests {
    use std::io::{self, PipeReader, PipeWriter, Write};

    use super::*;

    /// A channel to the test itself, and the two ends the helper would have.
    fn pair() -> (Channel, PipeReader, PipeWriter) {
        let (from_helper, helper_out) = io::pipe().unwrap();
        let (helper_in, to_helper) = io::pipe().unwrap();
        let channel = channel(from_helper.into(), to_helper.into());
        (channel, helper_in, helper_out)
    }

    #[test]
    fn it_carries_both_directions_and_sees_the_helper_end() {
        let (mut channel, mut helper_in, mut helper_out) = pair();
        channel.writer.write_all(b"request").unwrap();
        let mut request = [0; 7];
        helper_in.read_exact(&mut request).unwrap();
        assert_eq!(&request, b"request");
        helper_out.write_all(b"answer").unwrap();
        drop(helper_out);
        let mut answer = Vec::new();
        channel.reader.read_to_end(&mut answer).unwrap();
        assert_eq!(answer, b"answer");
    }

    #[test]
    fn only_the_whole_greeting_counts() {
        for (said, expected) in [(GREETING, true), (b"knock".as_slice(), false)] {
            let (mut channel, _helper_in, mut helper_out) = pair();
            helper_out.write_all(said).unwrap();
            drop(helper_out);
            assert_eq!(greeted(&mut channel), expected);
        }
    }
}
