//! The fact "this build has the ad-hoc signature" (`docs/design-updater.md`,
//! sections 7.6 and 9.2; issue #604).
//!
//! The row "`Confirm`, remote access on" of section 9.2 has a second
//! sentence for a macOS app with the ad-hoc signature: after an update, such
//! an app has a new designated requirement, so macOS asks for the password
//! before the new version reads its key of remote access (phone design 9.5).
//!
//! The core reads the fact from the code signature of its own program: the
//! flag `CS_ADHOC` of the code directory in the `LC_CODE_SIGNATURE` blob of
//! the Mach-O file. This is the signature that macOS checks, so a change of
//! the build (an `APPLE_SIGNING_IDENTITY`, a certificate of issue U10, a new
//! signature after the build) cannot make the fact wrong. The read uses only
//! `std::fs`: no call of the Security framework, no child process and no
//! `unsafe`.
//!
//! - `Some(true)`: macOS, and the code directory has the ad-hoc flag. A
//!   development build on Apple silicon has it too (the linker signs ad
//!   hoc).
//! - `Some(false)`: macOS, and the code directory has no ad-hoc flag (a
//!   Developer ID or another certificate).
//! - `None`: another system, a program with no signature, or a file that the
//!   core cannot read. The UI then shows the general sentence of the row,
//!   which is true in each case (section 9.2).

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// `MH_MAGIC_64` of a thin 64-bit Mach-O file, in the order of the file
/// (little endian on arm64 and x86_64).
const MH_MAGIC_64: u32 = 0xfeed_facf;
/// `FAT_MAGIC` of a universal file (big endian).
const FAT_MAGIC: u32 = 0xcafe_babe;
/// The size of `mach_header_64`.
const HEADER_64: u64 = 32;
/// `LC_CODE_SIGNATURE`.
const LC_CODE_SIGNATURE: u32 = 0x1d;
/// `CSMAGIC_EMBEDDED_SIGNATURE` of the super blob (big endian).
const EMBEDDED_SIGNATURE: u32 = 0xfade_0cc0;
/// `CSMAGIC_CODEDIRECTORY` (big endian).
const CODE_DIRECTORY: u32 = 0xfade_0c02;
/// `CSSLOT_CODEDIRECTORY`: the slot of the first code directory.
const SLOT_CODE_DIRECTORY: u32 = 0;
/// `CS_ADHOC`: the flag of an ad-hoc signature.
const CS_ADHOC: u32 = 0x0000_0002;
/// `CPU_TYPE_ARM64`.
const CPU_ARM64: u32 = 0x0100_000c;
/// `CPU_TYPE_X86_64`.
const CPU_X86_64: u32 = 0x0100_0007;
/// The most load commands that the read accepts. A real header has far
/// less.
const MAX_COMMANDS_BYTES: u32 = 1024 * 1024;
/// The most slices of a universal file that the read accepts.
const MAX_SLICES: u32 = 16;
/// The most blob entries of a super blob that the read accepts.
const MAX_BLOBS: u32 = 64;
/// The bytes of a code directory up to and with its flags: magic, length,
/// version, flags. A shorter code directory gives `None`.
const DIRECTORY_HEAD: u32 = 16;

/// The fact for this app: [`ad_hoc_signature_of`] for the program that runs,
/// only on macOS. A short blocking read of the program file.
#[must_use]
pub fn ad_hoc_signature_of_this_app() -> Option<bool> {
    if std::env::consts::OS != "macos" {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let fact = ad_hoc_signature_of_file(&exe);
    if fact.is_none() {
        tracing::info!(
            "the code signature of the app was not read; the update dialog shows the general text"
        );
    }
    fact
}

/// The fact for the Mach-O file `path`. `None` when the file has no
/// signature or does not read.
#[must_use]
pub fn ad_hoc_signature_of_file(path: &Path) -> Option<bool> {
    let mut file = std::fs::File::open(path).ok()?;
    ad_hoc_signature_of(&mut file, this_cpu())
}

/// The CPU type of this build, for the slice of a universal file.
fn this_cpu() -> Option<u32> {
    match std::env::consts::ARCH {
        "aarch64" => Some(CPU_ARM64),
        "x86_64" => Some(CPU_X86_64),
        _ => None,
    }
}

/// The fact for a Mach-O file in `file`: a thin 64-bit file, or the slice of
/// `cpu` in a universal file. `None` when the file has no code directory or
/// does not read.
pub fn ad_hoc_signature_of<R: Read + Seek>(file: &mut R, cpu: Option<u32>) -> Option<bool> {
    let magic = read_u32_at(file, 0, Order::Little)?;
    if magic == MH_MAGIC_64 {
        return thin(file, 0);
    }
    if read_u32_at(file, 0, Order::Big)? == FAT_MAGIC {
        let cpu = cpu?;
        let count = read_u32_at(file, 4, Order::Big)?;
        if count > MAX_SLICES {
            return None;
        }
        for index in 0..u64::from(count) {
            // `fat_arch`: cputype, cpusubtype, offset, size, align.
            let entry = 8 + index * 20;
            if read_u32_at(file, entry, Order::Big)? == cpu {
                let offset = read_u32_at(file, entry + 8, Order::Big)?;
                return thin(file, u64::from(offset));
            }
        }
    }
    None
}

/// The fact for the thin 64-bit Mach-O file at `start`.
fn thin<R: Read + Seek>(file: &mut R, start: u64) -> Option<bool> {
    if read_u32_at(file, start, Order::Little)? != MH_MAGIC_64 {
        return None;
    }
    let count = read_u32_at(file, start + 16, Order::Little)?;
    let size = read_u32_at(file, start + 20, Order::Little)?;
    if size > MAX_COMMANDS_BYTES {
        return None;
    }
    let end = start + HEADER_64 + u64::from(size);
    let mut at = start + HEADER_64;
    for _ in 0..count {
        if at + 8 > end {
            return None;
        }
        let command = read_u32_at(file, at, Order::Little)?;
        let command_size = read_u32_at(file, at + 4, Order::Little)?;
        if command_size < 8 {
            return None;
        }
        if command == LC_CODE_SIGNATURE {
            // `linkedit_data_command`: cmd, cmdsize, dataoff, datasize.
            let data = read_u32_at(file, at + 8, Order::Little)?;
            return code_directory_flags(file, start + u64::from(data))
                .map(|flags| flags & CS_ADHOC != 0);
        }
        at += u64::from(command_size);
    }
    None
}

/// The flags of the first code directory of the super blob at `blob`. The
/// code directory must be at least [`DIRECTORY_HEAD`] bytes long by its own
/// length, and lie inside the super blob by the length of the super blob.
fn code_directory_flags<R: Read + Seek>(file: &mut R, blob: u64) -> Option<u32> {
    if read_u32_at(file, blob, Order::Big)? != EMBEDDED_SIGNATURE {
        return None;
    }
    let blob_length = u64::from(read_u32_at(file, blob + 4, Order::Big)?);
    let count = read_u32_at(file, blob + 8, Order::Big)?;
    if count > MAX_BLOBS {
        return None;
    }
    for index in 0..u64::from(count) {
        // `CS_BlobIndex`: type, offset from the start of the super blob.
        let entry = blob + 12 + index * 8;
        if read_u32_at(file, entry, Order::Big)? == SLOT_CODE_DIRECTORY {
            let offset = u64::from(read_u32_at(file, entry + 4, Order::Big)?);
            let directory = blob + offset;
            if read_u32_at(file, directory, Order::Big)? != CODE_DIRECTORY {
                return None;
            }
            // `CS_CodeDirectory`: magic, length, version, flags.
            let length = read_u32_at(file, directory + 4, Order::Big)?;
            if length < DIRECTORY_HEAD || offset + u64::from(length) > blob_length {
                return None;
            }
            return read_u32_at(file, directory + 12, Order::Big);
        }
    }
    None
}

#[derive(Clone, Copy)]
enum Order {
    Little,
    Big,
}

fn read_u32_at<R: Read + Seek>(file: &mut R, at: u64, order: Order) -> Option<u32> {
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut bytes = [0_u8; 4];
    file.read_exact(&mut bytes).ok()?;
    Some(match order {
        Order::Little => u32::from_le_bytes(bytes),
        Order::Big => u32::from_be_bytes(bytes),
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// A thin Mach-O file with one load command before `LC_CODE_SIGNATURE`,
    /// and a super blob with a requirements blob and a code directory with
    /// `flags`. `None`: no `LC_CODE_SIGNATURE`.
    fn thin_file(flags: Option<u32>) -> Vec<u8> {
        let mut file = Vec::new();
        let commands: u32 = if flags.is_some() { 2 } else { 1 };
        let commands_size: u32 = if flags.is_some() { 24 + 16 } else { 24 };
        for word in [MH_MAGIC_64, CPU_ARM64, 0, 2, commands, commands_size, 0, 0] {
            file.extend_from_slice(&word.to_le_bytes());
        }
        // A load command of 24 bytes that is not the signature.
        for word in [0x19_u32, 24, 0, 0, 0, 0] {
            file.extend_from_slice(&word.to_le_bytes());
        }
        let Some(flags) = flags else {
            return file;
        };
        let data = 96_u32;
        for word in [LC_CODE_SIGNATURE, 16, data, 64] {
            file.extend_from_slice(&word.to_le_bytes());
        }
        file.resize(data as usize, 0);
        // The super blob: two entries, the requirements (slot 2) first.
        for word in [EMBEDDED_SIGNATURE, 64, 2, 2, 28, SLOT_CODE_DIRECTORY, 36] {
            file.extend_from_slice(&word.to_be_bytes());
        }
        // The requirements blob (8 bytes), then the code directory.
        for word in [
            0xfade_0c01_u32,
            8,
            CODE_DIRECTORY,
            28,
            0x2_0400,
            flags,
            0,
            0,
            0,
        ] {
            file.extend_from_slice(&word.to_be_bytes());
        }
        file
    }

    /// A universal file with an x86_64 slice and an arm64 slice.
    fn fat_file(x86_flags: u32, arm_flags: u32) -> Vec<u8> {
        let x86 = thin_file(Some(x86_flags));
        let arm = thin_file(Some(arm_flags));
        let x86_at = 4096_u32;
        let arm_at = 8192_u32;
        let mut file = Vec::new();
        file.extend_from_slice(&FAT_MAGIC.to_be_bytes());
        file.extend_from_slice(&2_u32.to_be_bytes());
        for (cpu, at, len) in [
            (CPU_X86_64, x86_at, x86.len()),
            (CPU_ARM64, arm_at, arm.len()),
        ] {
            for word in [cpu, 0, at, u32::try_from(len).unwrap(), 12] {
                file.extend_from_slice(&word.to_be_bytes());
            }
        }
        file.resize(x86_at as usize, 0);
        file.extend_from_slice(&x86);
        file.resize(arm_at as usize, 0);
        file.extend_from_slice(&arm);
        file
    }

    fn fact(bytes: Vec<u8>, cpu: Option<u32>) -> Option<bool> {
        ad_hoc_signature_of(&mut Cursor::new(bytes), cpu)
    }

    #[test]
    fn the_ad_hoc_flag_of_the_code_directory_decides() {
        // `flags=0x20002(adhoc,linker-signed)` and `flags=0x10002(adhoc,runtime)`.
        assert_eq!(fact(thin_file(Some(0x2_0002)), None), Some(true));
        assert_eq!(fact(thin_file(Some(0x1_0002)), None), Some(true));
        // A Developer ID: `flags=0x10000(runtime)`.
        assert_eq!(fact(thin_file(Some(0x1_0000)), None), Some(false));
        assert_eq!(fact(thin_file(Some(0)), None), Some(false));
    }

    #[test]
    fn no_signature_and_a_file_that_does_not_read_give_none() {
        assert_eq!(fact(thin_file(None), None), None);
        assert_eq!(fact(Vec::new(), None), None);
        assert_eq!(fact(b"#!/bin/sh\n".to_vec(), None), None);
        // A file that ends in the middle of the signature.
        let mut short = thin_file(Some(0x2_0002));
        short.truncate(110);
        assert_eq!(fact(short, None), None);
        // A super blob with a wrong magic.
        let mut wrong = thin_file(Some(0x2_0002));
        wrong[96] = 0;
        assert_eq!(fact(wrong, None), None);
        // Review of PR #627, P3-3: a code directory of length 8 ends before
        // its flags; the bytes after it are not flags.
        let mut short_directory = thin_file(Some(0x2_0002));
        let length_at = 96 + 36 + 4;
        short_directory[length_at..length_at + 4].copy_from_slice(&8_u32.to_be_bytes());
        assert_eq!(fact(short_directory, None), None);
        // A code directory that goes past the end of the super blob.
        let mut outside = thin_file(Some(0x2_0002));
        outside[length_at..length_at + 4].copy_from_slice(&29_u32.to_be_bytes());
        assert_eq!(fact(outside, None), None);
    }

    #[test]
    fn a_universal_file_gives_the_fact_of_the_slice_of_this_cpu() {
        let file = fat_file(0x1_0000, 0x2_0002);
        assert_eq!(fact(file.clone(), Some(CPU_ARM64)), Some(true));
        assert_eq!(fact(file.clone(), Some(CPU_X86_64)), Some(false));
        assert_eq!(fact(file, None), None);
    }

    /// The program of this test: on macOS on Apple silicon the linker signs
    /// each program ad hoc. On each other system the fact is `None`.
    #[test]
    fn the_program_of_the_test_on_this_system() {
        let fact = ad_hoc_signature_of_this_app();
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "aarch64") => assert_eq!(fact, Some(true)),
            // On an Intel Mac the linker signs nothing by default.
            ("macos", _) => {}
            _ => assert_eq!(fact, None),
        }
    }
}
