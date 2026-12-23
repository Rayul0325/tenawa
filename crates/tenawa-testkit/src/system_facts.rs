//! Two facts about the computer that a test of the service on Windows asks the system itself (Windows only; the
//! tests that use them run on the GitHub runner):
//!
//! - [`listeners_of`]: the rows of the listener tables of TCP and UDP (both address families) that belong to one
//!   process. The service must hold none while it runs ("nothing listens on TCP or UDP"). The tables are read with
//!   `GetExtendedTcpTable` and `GetExtendedUdpTable` (owner-process classes), which show the table of the whole
//!   computer to any account but no data of the other processes' sockets beyond their rows. Nothing is shelled out
//!   and no other process' row is kept: only the count of the rows whose owner is the asked process.
//! - [`descriptor_with_label`]: the owner, the access list and the mandatory label of the object a handle is open
//!   on, as the bytes of a self-relative security descriptor (the label is the part of the system access list that
//!   `LABEL_SECURITY_INFORMATION` asks for; it needs the right to read the security, `READ_CONTROL`, and no other).
//!
//! Every `unsafe` here is one call of the system in one statement, with a `// SAFETY:` comment and allowed on that
//! statement alone.

use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID,
    MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, MIB_UDP6ROW_OWNER_PID, MIB_UDP6TABLE_OWNER_PID,
    MIB_UDPROW_OWNER_PID, MIB_UDPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER, UDP_TABLE_OWNER_PID,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, LABEL_SECURITY_INFORMATION,
    OWNER_SECURITY_INFORMATION,
};

/// `ERROR_INSUFFICIENT_BUFFER`: the table grew between the size query and the read.
const INSUFFICIENT_BUFFER: u32 = 122;

/// How many rows of the listener tables belong to one process: TCP in listening state, and UDP, each for
/// IPv4 and IPv6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Listeners {
    pub tcp4: usize,
    pub tcp6: usize,
    pub udp4: usize,
    pub udp6: usize,
}

impl Listeners {
    /// The number of rows in all four tables.
    pub fn total(&self) -> usize {
        self.tcp4 + self.tcp6 + self.udp4 + self.udp6
    }

    /// `tcp4=0 tcp6=0 udp4=0 udp6=0`, for a line of a test.
    pub fn line(&self) -> String {
        format!("tcp4={} tcp6={} udp4={} udp6={}", self.tcp4, self.tcp6, self.udp4, self.udp6)
    }
}

/// Ask for a table until it fits: `ask(buffer pointer, size)` is one call of the system and returns its code.
fn table(mut ask: impl FnMut(*mut core::ffi::c_void, &mut u32) -> u32) -> Result<Vec<u8>, String> {
    let mut size = 0u32;
    // The first call, with no buffer, says how large the table is. (A table that is empty still has its count.)
    let first = ask(std::ptr::null_mut(), &mut size);
    if first != INSUFFICIENT_BUFFER && first != 0 {
        return Err(format!("the size of the table cannot be asked: code {first}"));
    }
    for _ in 0..5 {
        // A little more than asked: the table may grow between the two calls.
        let mut buffer = vec![0u8; size as usize + 4096];
        let mut given = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
        match ask(buffer.as_mut_ptr().cast(), &mut given) {
            0 => {
                buffer.truncate(given as usize);
                return Ok(buffer);
            }
            INSUFFICIENT_BUFFER => size = given,
            code => return Err(format!("the table cannot be read: code {code}")),
        }
    }
    Err("the table kept growing".to_string())
}

fn tcp(family: u16) -> Result<Vec<u8>, String> {
    table(|buffer, size| {
        // SAFETY: `buffer` is null (a size query) or points at `*size` writable bytes (the length that is given);
        // `size` is a place for the length; the sort order is off, the family and the class are constants of the
        // system; nothing is kept.
        #[allow(unsafe_code)]
        unsafe {
            GetExtendedTcpTable(buffer, size, 0, u32::from(family), TCP_TABLE_OWNER_PID_LISTENER, 0)
        }
    })
}

fn udp(family: u16) -> Result<Vec<u8>, String> {
    table(|buffer, size| {
        // SAFETY: as for the TCP table: a null buffer for the size, else `*size` writable bytes; nothing is kept.
        #[allow(unsafe_code)]
        unsafe {
            GetExtendedUdpTable(buffer, size, 0, u32::from(family), UDP_TABLE_OWNER_PID, 0)
        }
    })
}

/// The IPv4 addresses and ports that the process `pid` listens on over TCP.
pub fn tcp4_listening_of(pid: u32) -> Result<Vec<std::net::SocketAddrV4>, String> {
    use std::mem::{offset_of, size_of};
    Ok(crate::rig::table_ipv4_of(
        &tcp(AF_INET)?,
        offset_of!(MIB_TCPTABLE_OWNER_PID, table),
        size_of::<MIB_TCPROW_OWNER_PID>(),
        offset_of!(MIB_TCPROW_OWNER_PID, dwOwningPid),
        offset_of!(MIB_TCPROW_OWNER_PID, dwLocalAddr),
        offset_of!(MIB_TCPROW_OWNER_PID, dwLocalPort),
        pid,
    ))
}

/// The rows of the listener tables that belong to the process `pid`.
///
/// # Errors
///
/// What the system said when a table could not be read.
pub fn listeners_of(pid: u32) -> Result<Listeners, String> {
    use std::mem::{offset_of, size_of};
    let tcp4 = tcp(AF_INET)?;
    let tcp6 = tcp(AF_INET6)?;
    let udp4 = udp(AF_INET)?;
    let udp6 = udp(AF_INET6)?;
    Ok(Listeners {
        tcp4: crate::rig::table_rows_of(
            &tcp4,
            offset_of!(MIB_TCPTABLE_OWNER_PID, table),
            size_of::<MIB_TCPROW_OWNER_PID>(),
            offset_of!(MIB_TCPROW_OWNER_PID, dwOwningPid),
            pid,
        ),
        tcp6: crate::rig::table_rows_of(
            &tcp6,
            offset_of!(MIB_TCP6TABLE_OWNER_PID, table),
            size_of::<MIB_TCP6ROW_OWNER_PID>(),
            offset_of!(MIB_TCP6ROW_OWNER_PID, dwOwningPid),
            pid,
        ),
        udp4: crate::rig::table_rows_of(
            &udp4,
            offset_of!(MIB_UDPTABLE_OWNER_PID, table),
            size_of::<MIB_UDPROW_OWNER_PID>(),
            offset_of!(MIB_UDPROW_OWNER_PID, dwOwningPid),
            pid,
        ),
        udp6: crate::rig::table_rows_of(
            &udp6,
            offset_of!(MIB_UDP6TABLE_OWNER_PID, table),
            size_of::<MIB_UDP6ROW_OWNER_PID>(),
            offset_of!(MIB_UDP6ROW_OWNER_PID, dwOwningPid),
            pid,
        ),
    })
}

/// The owner, the access list and the label of the object `object` (a file, a pipe) is open on, as the bytes of a
/// self-relative security descriptor (`rig::label_of` reads the label from them). It is open with at least the right
/// to read its security.
///
/// # Errors
///
/// What the system said.
pub fn descriptor_with_label(object: &impl AsRawHandle) -> Result<Vec<u8>, String> {
    let handle = object.as_raw_handle();
    let wanted = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION;
    let mut needed = 0u32;
    // SAFETY: a size query: no buffer is given (null, length 0), `needed` is a place for one u32.
    #[allow(unsafe_code)]
    let _ = unsafe { GetKernelObjectSecurity(handle, wanted, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return Err(format!("the size of the security cannot be asked: {}", std::io::Error::last_os_error()));
    }
    let mut buffer = vec![0u8; needed as usize];
    let mut given = 0u32;
    // SAFETY: `buffer` has `needed` writable bytes, which is the length that is given.
    #[allow(unsafe_code)]
    let read =
        unsafe { GetKernelObjectSecurity(handle, wanted, buffer.as_mut_ptr().cast(), needed, &mut given) };
    if read == 0 {
        return Err(format!("the security cannot be read: {}", std::io::Error::last_os_error()));
    }
    Ok(buffer)
}
