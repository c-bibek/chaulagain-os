// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A sound card's control interface in the kernel (ALSA, <sound/asound.h>),
//! as far as capture switches need it: listing elements, writing boolean
//! ones, and locking them. A lock lets only the file that took it write the
//! element or release it; the kernel drops it when that file closes.

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

use libc::{c_int, c_long, c_uint};

const NAME_LENGTH: usize = 44;
const INTERFACE_MIXER: c_int = 2;
const TYPE_BOOLEAN: c_int = 1;
// The values an element holds at most, as integers.
const VALUES: usize = 128;

// The kernel's structures: every field is there for their layout, some
// only for the kernel to read or fill.

/// An element's identity: struct snd_ctl_elem_id.
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct ElementId {
    numid: c_uint,
    interface: c_int,
    device: c_uint,
    subdevice: c_uint,
    name: [u8; NAME_LENGTH],
    index: c_uint,
}

impl ElementId {
    const EMPTY: ElementId =
        ElementId { numid: 0, interface: 0, device: 0, subdevice: 0, name: [0; NAME_LENGTH], index: 0 };

    pub fn name(&self) -> &[u8] {
        let end = self.name.iter().position(|&c| c == 0).unwrap_or(NAME_LENGTH);
        &self.name[..end]
    }
}

// struct snd_ctl_elem_list
#[repr(C)]
#[allow(dead_code)]
struct ElementList {
    offset: c_uint,
    space: c_uint,
    used: c_uint,
    count: c_uint,
    ids: *mut ElementId,
    reserved: [u8; 50],
}

// struct snd_ctl_elem_info; its value ranges are left as bytes, aligned as
// the union of longs and 64-bit integers they are.
#[repr(C)]
#[allow(dead_code)]
struct ElementInfo {
    id: ElementId,
    kind: c_int,
    access: c_uint,
    count: c_uint,
    owner: libc::pid_t,
    _align: [i64; 0],
    ranges: [u8; 128],
    reserved: [u8; 64],
}

// struct snd_ctl_elem_value, with its values as the longs a boolean or an
// integer element takes; the union they are in is that size and aligned
// for 64-bit integers.
#[repr(C)]
#[allow(dead_code)]
struct ElementValue {
    id: ElementId,
    indirect: c_uint,
    _align: [i64; 0],
    integers: [c_long; VALUES],
    reserved: [u8; 128],
}

impl ElementValue {
    fn new(id: ElementId) -> Self {
        ElementValue { id, indirect: 0, _align: [], integers: [0; VALUES], reserved: [0; 128] }
    }
}

const ELEM_LIST: libc::Ioctl = libc::_IOWR::<ElementList>(b'U' as u32, 0x10);
const ELEM_INFO: libc::Ioctl = libc::_IOWR::<ElementInfo>(b'U' as u32, 0x11);
#[cfg(test)]
const ELEM_READ: libc::Ioctl = libc::_IOWR::<ElementValue>(b'U' as u32, 0x12);
const ELEM_WRITE: libc::Ioctl = libc::_IOWR::<ElementValue>(b'U' as u32, 0x13);
const ELEM_LOCK: libc::Ioctl = libc::_IOW::<ElementId>(b'U' as u32, 0x14);
const ELEM_UNLOCK: libc::Ioctl = libc::_IOW::<ElementId>(b'U' as u32, 0x15);

/// ioctl(2) on a control node.
///
/// # Safety
///
/// `argument` must be what the kernel takes for `request`, and every
/// pointer in it valid for what the kernel writes there.
unsafe fn control<T>(card: BorrowedFd<'_>, request: libc::Ioctl, argument: &mut T) -> io::Result<()> {
    // SAFETY: the caller vouches for the argument, which outlives the call.
    if unsafe { libc::ioctl(card.as_raw_fd(), request, argument as *mut T) } < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// The card's capture switches: its mixer elements named "Capture Switch",
/// or "<source> Capture Switch". None when it has no element list.
pub fn capture_switches(card: BorrowedFd<'_>) -> Vec<ElementId> {
    let mut list =
        ElementList { offset: 0, space: 0, used: 0, count: 0, ids: std::ptr::null_mut(), reserved: [0; 50] };
    // SAFETY: with no space the kernel only counts, into `list`.
    if unsafe { control(card, ELEM_LIST, &mut list) }.is_err() {
        return Vec::new();
    }
    let mut ids = vec![ElementId::EMPTY; list.count as usize];
    list.space = list.count;
    list.ids = ids.as_mut_ptr();
    // SAFETY: `ids` holds the `space` ids the kernel may write.
    if unsafe { control(card, ELEM_LIST, &mut list) }.is_err() {
        return Vec::new();
    }
    ids.truncate(list.used as usize);
    ids.retain(|id| id.interface == INTERFACE_MIXER && id.name().ends_with(b"Capture Switch"));
    ids
}

/// Sets every value of a boolean element; an element of another type is
/// an error, with whatever error the thread had last.
pub fn write_switch(card: BorrowedFd<'_>, id: &ElementId, on: bool) -> io::Result<()> {
    let mut info = ElementInfo {
        id: *id,
        kind: 0,
        access: 0,
        count: 0,
        owner: 0,
        _align: [],
        ranges: [0; 128],
        reserved: [0; 64],
    };
    // SAFETY: an element info for ELEM_INFO, without pointers.
    unsafe { control(card, ELEM_INFO, &mut info) }?;
    if info.kind != TYPE_BOOLEAN {
        return Err(io::Error::last_os_error());
    }
    let mut value = ElementValue::new(info.id);
    for slot in value.integers.iter_mut().take(info.count as usize) {
        *slot = c_long::from(on);
    }
    // SAFETY: an element value for ELEM_WRITE, without pointers.
    unsafe { control(card, ELEM_WRITE, &mut value) }
}

/// Locks the element to this file.
pub fn lock(card: BorrowedFd<'_>, id: &ElementId) -> io::Result<()> {
    let mut id = *id;
    // SAFETY: an element id for ELEM_LOCK, which the kernel only reads.
    unsafe { control(card, ELEM_LOCK, &mut id) }
}

pub fn unlock(card: BorrowedFd<'_>, id: &ElementId) -> io::Result<()> {
    let mut id = *id;
    // SAFETY: an element id for ELEM_UNLOCK, which the kernel only reads.
    unsafe { control(card, ELEM_UNLOCK, &mut id) }
}

/// The element's values, as integers.
#[cfg(test)]
fn read_values(card: BorrowedFd<'_>, id: &ElementId) -> io::Result<Vec<c_long>> {
    let mut value = ElementValue::new(*id);
    // SAFETY: an element value for ELEM_READ, without pointers.
    unsafe { control(card, ELEM_READ, &mut value) }?;
    Ok(value.integers.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::os::fd::AsFd;

    // What <sound/asound.h> makes of these on 64-bit Linux.
    #[cfg(all(target_pointer_width = "64", any(target_arch = "x86_64", target_arch = "aarch64")))]
    #[test]
    fn layouts_match_the_kernel() {
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<ElementId>(), 64);
        assert_eq!(size_of::<ElementList>(), 80);
        assert_eq!(size_of::<ElementInfo>(), 272);
        assert_eq!(offset_of!(ElementInfo, ranges), 80);
        assert_eq!(size_of::<ElementValue>(), 1224);
        assert_eq!(offset_of!(ElementValue, integers), 72);
        assert_eq!(ELEM_LIST, 0xc050_5510);
        assert_eq!(ELEM_INFO, 0xc110_5511);
        assert_eq!(ELEM_READ, 0xc4c8_5512);
        assert_eq!(ELEM_WRITE, 0xc4c8_5513);
        assert_eq!(ELEM_LOCK, 0x4040_5514);
        assert_eq!(ELEM_UNLOCK, 0x4040_5515);
    }

    #[test]
    fn a_file_that_is_no_card_has_no_switches() {
        let null = File::open("/dev/null").unwrap();
        assert!(capture_switches(null.as_fd()).is_empty());
    }

    // The computer's own cards, read only: run with --ignored to compare
    // with what the kernel reports elsewhere.
    #[test]
    #[ignore]
    fn print_capture_switches_of_this_computer() {
        let mut cards: Vec<_> = std::fs::read_dir("/dev/snd")
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("controlC"))
            .collect();
        cards.sort();
        for path in cards {
            let card = File::open(&path).unwrap();
            for id in capture_switches(card.as_fd()) {
                let mut info = ElementInfo {
                    id,
                    kind: 0,
                    access: 0,
                    count: 0,
                    owner: 0,
                    _align: [],
                    ranges: [0; 128],
                    reserved: [0; 64],
                };
                // SAFETY: as in write_switch.
                unsafe { control(card.as_fd(), ELEM_INFO, &mut info) }.unwrap();
                let values = read_values(card.as_fd(), &id).unwrap();
                println!(
                    "{} numid={} name='{}' index={} type={} count={} values={:?}",
                    path.display(),
                    id.numid,
                    String::from_utf8_lossy(id.name()),
                    id.index,
                    info.kind,
                    info.count,
                    &values[..info.count as usize]
                );
            }
        }
    }
}
