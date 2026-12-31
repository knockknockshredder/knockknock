//! The two ends of a helper's standard streams, with waits that the app can end.
//! A blocked read on a descriptor cannot be interrupted from another thread, so
//! every read and write waits for the descriptor and for a second pipe, which
//! closing writes to.

use std::io::{self, PipeReader, PipeWriter, Read, Write};
use std::os::fd::{AsRawFd as _, OwnedFd, RawFd};
use std::sync::Arc;

use knockknock_engine::elevated::GREETING;

use super::{Channel, Closer};

/// Reads from `from_helper` and writes to `to_helper`.
pub(super) fn channel(from_helper: OwnedFd, to_helper: OwnedFd) -> io::Result<Channel> {
    let (closed, close) = io::pipe()?;
    let closed = Arc::new(closed);
    let reader = End::new(from_helper, closed.clone())?;
    let writer = End::new(to_helper, closed)?;
    Ok(Channel {
        reader: Box::new(reader),
        writer: Box::new(writer),
        closer: closer(close),
    })
}

fn closer(close: PipeWriter) -> Closer {
    Closer::new(move || {
        // The byte is never read, so every later wait sees it too. If both
        // ends are gone already, nothing waits.
        let _ = (&close).write(&[0]);
    })
}

/// Whether the helper says that it runs. It ends without that when the prompt
/// is declined or the program does not start.
pub(super) fn greeted(channel: &mut Channel) -> bool {
    let mut greeting = [0; GREETING.len()];
    channel.reader.read_exact(&mut greeting).is_ok() && greeting == GREETING
}

struct End {
    fd: OwnedFd,
    closed: Arc<PipeReader>,
}

impl End {
    fn new(fd: OwnedFd, closed: Arc<PipeReader>) -> io::Result<Self> {
        // A write of a long request must not block in the kernel, where closing
        // could not end it.
        // SAFETY: `fd` is open; these calls take no pointers.
        let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
        // SAFETY: as above.
        if flags < 0
            || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { fd, closed })
    }

    /// Run `call` once the descriptor is ready for `events`, unless closed.
    fn when_ready(
        &self,
        events: libc::c_short,
        mut call: impl FnMut(RawFd) -> libc::ssize_t,
    ) -> io::Result<usize> {
        loop {
            let watch = |fd, events| libc::pollfd {
                fd,
                events,
                revents: 0,
            };
            let mut watched = [
                watch(self.fd.as_raw_fd(), events),
                watch(self.closed.as_raw_fd(), libc::POLLIN),
            ];
            // SAFETY: `watched` is writable and its length is passed with it.
            // A negative timeout waits until one of the two is ready.
            let ready = unsafe { libc::poll(watched.as_mut_ptr(), watched.len() as _, -1) };
            if ready >= 0 {
                if watched[1].revents != 0 {
                    // Not `Interrupted`, which readers try again.
                    return Err(io::ErrorKind::ConnectionAborted.into());
                }
                let done = call(self.fd.as_raw_fd());
                if done >= 0 {
                    return Ok(done as usize);
                }
            }
            let error = io::Error::last_os_error();
            match error.kind() {
                io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock => {}
                _ => return Err(error),
            }
        }
    }
}

impl Read for End {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        // SAFETY: the buffer is writable for the length passed with it.
        self.when_ready(libc::POLLIN, |fd| unsafe {
            libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len())
        })
    }
}

impl Write for End {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        // SIGPIPE is ignored in a Rust program, so a gone helper is an error.
        // SAFETY: the buffer is readable for the length passed with it.
        self.when_ready(libc::POLLOUT, |fd| unsafe {
            libc::write(fd, buffer.as_ptr().cast(), buffer.len())
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A channel to the test itself, and the two ends the helper would have.
    fn pair() -> (Channel, PipeReader, PipeWriter) {
        let (from_helper, helper_out) = io::pipe().unwrap();
        let (helper_in, to_helper) = io::pipe().unwrap();
        let channel = channel(from_helper.into(), to_helper.into()).unwrap();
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
    fn closing_ends_a_read_and_a_write_that_wait_for_a_silent_helper() {
        let (mut channel, _helper_in, _helper_out) = pair();
        let closer = channel.closer.clone();
        let closing = std::thread::spawn(move || closer.close());
        // Larger than the pipe holds, and nothing reads it.
        let written = channel.writer.write_all(&vec![0; 16 << 20]);
        assert_eq!(
            written.unwrap_err().kind(),
            io::ErrorKind::ConnectionAborted
        );
        let read = channel.reader.read(&mut [0]);
        assert_eq!(read.unwrap_err().kind(), io::ErrorKind::ConnectionAborted);
        closing.join().unwrap();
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
