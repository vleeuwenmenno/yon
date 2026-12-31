//! Passing open files between processes.

use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, recvmsg, sendmsg};
use std::io::{Error, ErrorKind, IoSlice, IoSliceMut, Result};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};

/// Passes an open file to another process, with one byte.
pub fn send_file(socket: impl AsFd, file: impl AsFd) -> Result<()> {
    let files = [file.as_fd()];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    control.push(SendAncillaryMessage::ScmRights(&files));
    sendmsg(socket, &[IoSlice::new(&[0])], &mut control, SendFlags::NOSIGNAL)?;
    Ok(())
}

/// Receives what [`send_file`] sent.
pub fn receive_file(socket: impl AsFd) -> Result<OwnedFd> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    recvmsg(socket, &mut [IoSliceMut::new(&mut [0])], &mut control, RecvFlags::CMSG_CLOEXEC)?;
    let files = control.drain().filter_map(|m| if let RecvAncillaryMessage::ScmRights(files) = m { Some(files) } else { None });
    files.flatten().next().ok_or(Error::new(ErrorKind::UnexpectedEof, "no file was passed"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Answer, receive, send};
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    #[test]
    fn a_file_passes_through_a_socket() {
        let (mut a, mut b) = UnixStream::pair().unwrap();
        let (mut near, far) = UnixStream::pair().unwrap();
        send(&mut a, &Answer::Accepted(2)).unwrap();
        send_file(&a, &far).unwrap();
        drop(far);
        assert_eq!(receive::<Answer>(&mut b, 100).unwrap(), Answer::Accepted(2));
        let mut far = UnixStream::from(receive_file(&b).unwrap());
        near.write_all(b"hi").unwrap();
        let mut two = [0; 2];
        far.read_exact(&mut two).unwrap();
        assert_eq!(&two, b"hi");
        a.write_all(&[0]).unwrap();
        assert!(receive_file(&b).is_err(), "a byte without a file");
        drop(a);
        assert!(receive_file(&b).is_err(), "nothing");
    }
}
