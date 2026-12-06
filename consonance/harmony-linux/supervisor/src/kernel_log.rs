// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::{ErrorKind, Read, Seek, SeekFrom};

pub const KERNEL_LOG_PATH: &str = "/dev/kmsg";
const RECORD_BYTES: usize = 8192;
const KERNEL_FACILITY_LIMIT: u32 = 8;
const DRAIN_RECORDS: usize = 4096;
const UNWRITTEN_EXTENT: &str = "failed to convert unwritten extents to written extents";

#[must_use]
pub fn unwritten_extent_reported(text: &str, device: &str) -> bool {
    !device.is_empty()
        && text
            .strip_prefix("EXT4-fs (")
            .and_then(|rest| rest.split_once("): "))
            .is_some_and(|(name, message)| name == device && message.starts_with(UNWRITTEN_EXTENT))
}

#[must_use]
pub fn record_text(record: &[u8]) -> Option<&str> {
    let start = record.iter().position(|&byte| byte == b';')? + 1;
    let prefix_end = record.iter().position(|&byte| byte == b',')?;
    let prefix: u32 = std::str::from_utf8(&record[..prefix_end])
        .ok()?
        .parse()
        .ok()?;
    if prefix >= KERNEL_FACILITY_LIMIT {
        return None;
    }
    let text = &record[start..];
    let end = text
        .iter()
        .position(|&byte| byte == b'\n')
        .unwrap_or(text.len());
    std::str::from_utf8(&text[..end]).ok()
}

struct Watch {
    node: u16,
    device: String,
    open: bool,
    unwritten_extent: bool,
}

pub struct KernelLog<R = std::fs::File> {
    source: R,
    record: Vec<u8>,
    watches: Vec<Watch>,
}

#[cfg(unix)]
impl KernelLog {
    pub fn open() -> Result<Self, String> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(KERNEL_LOG_PATH)
            .map_err(|error| format!("{KERNEL_LOG_PATH}: {error}"))?;
        Self::at_end(file)
    }
}

impl<R: Read + Seek> KernelLog<R> {
    pub fn at_end(mut source: R) -> Result<Self, String> {
        source
            .seek(SeekFrom::End(0))
            .map_err(|error| format!("{KERNEL_LOG_PATH}: {error}"))?;
        Ok(Self {
            source,
            record: vec![0; RECORD_BYTES],
            watches: Vec::new(),
        })
    }

    pub fn watch(&mut self, node: u16, device: &str) -> Result<(), String> {
        self.drain()?;
        self.watches.retain(|watch| watch.node != node);
        self.watches.push(Watch {
            node,
            device: device.to_owned(),
            open: true,
            unwritten_extent: false,
        });
        Ok(())
    }

    pub fn stop(&mut self, node: u16) -> Result<(), String> {
        if self
            .watches
            .iter()
            .any(|watch| watch.node == node && watch.open)
        {
            self.drain()?;
        }
        for watch in &mut self.watches {
            if watch.node == node {
                watch.open = false;
            }
        }
        Ok(())
    }

    pub fn take(&mut self, node: u16) -> Result<bool, String> {
        self.stop(node)?;
        let unwritten_extent = self
            .watches
            .iter()
            .any(|watch| watch.node == node && watch.unwritten_extent);
        self.watches.retain(|watch| watch.node != node);
        Ok(unwritten_extent)
    }

    fn drain(&mut self) -> Result<(), String> {
        for _ in 0..DRAIN_RECORDS {
            match self.source.read(&mut self.record) {
                Ok(0) => return Ok(()),
                Ok(length) => self.observe(length),
                Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(()),
                Err(error)
                    if matches!(error.kind(), ErrorKind::BrokenPipe | ErrorKind::Interrupted) => {}
                Err(error) => return Err(format!("{KERNEL_LOG_PATH}: {error}")),
            }
        }
        self.source
            .seek(SeekFrom::End(0))
            .map(|_| ())
            .map_err(|error| format!("{KERNEL_LOG_PATH}: {error}"))
    }

    fn observe(&mut self, length: usize) {
        let Some(text) = record_text(&self.record[..length.min(self.record.len())]) else {
            return;
        };
        for watch in self.watches.iter_mut().filter(|watch| watch.open) {
            if unwritten_extent_reported(text, &watch.device) {
                watch.unwritten_extent = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DRAIN_RECORDS, KernelLog, record_text, unwritten_extent_reported};
    use std::collections::VecDeque;
    use std::io::{self, ErrorKind, Read, Seek, SeekFrom};

    const UNWRITTEN: &str = "EXT4-fs (dm-1): failed to convert unwritten extents to written extents -- potential data loss!  (inode 15, error -5)";

    #[test]
    fn the_real_unwritten_extent_line_names_its_device() {
        assert!(unwritten_extent_reported(UNWRITTEN, "dm-1"));
        for other in ["dm-0", "dm-11", "dm-", ""] {
            assert!(!unwritten_extent_reported(UNWRITTEN, other), "{other}");
        }
        assert!(!unwritten_extent_reported(
            "EXT4-fs (): failed to convert unwritten extents to written extents",
            ""
        ));
    }

    #[test]
    fn the_other_real_io_lines_report_no_unwritten_extent() {
        for text in [
            "EXT4-fs warning (device dm-1): ext4_end_bio:368: I/O error 10 writing to inode 15 starting block 4151)",
            "Buffer I/O error on device dm-1, logical block 4151",
            "Buffer I/O error on dev dm-1, logical block 33, lost async page write",
            "Buffer I/O error on dev dm-1, logical block 32801, lost sync page write",
            "Aborting journal on device dm-1-8.",
            "EXT4-fs (dm-1): mounted filesystem f4791cca-bc20-4d4e-aa8a-463c531134ee r/w with ordered data mode. Quota mode: disabled.",
            "EXT4-fs (dm-1): unmounting filesystem f4791cca-bc20-4d4e-aa8a-463c531134ee.",
            "JBD2: I/O error when updating journal superblock for dm-1-8.",
            "EXT4-fs error (device dm-1): ext4_put_super:1304: comm supervisor: Couldn't clean up the journal",
            "EXT4-fs (dm-1): previous I/O error to superblock detected",
            "EXT4-fs (dm-1): I/O error while writing superblock",
            "EXT4-fs (dm-1): Remounting filesystem read-only",
            "EXT4-fs (dm-1): recovery complete",
            "harmony_pvclock: exit-count clock page registered at 0x0000000002dc1000 (abi 1, counter 2000000000 Hz)",
            "buffer_io_error: 12 callbacks suppressed",
            "EXT4-fs: 3 callbacks suppressed",
        ] {
            assert!(!unwritten_extent_reported(text, "dm-1"), "{text}");
        }
    }

    #[test]
    fn malformed_and_adversarial_lines_report_nothing() {
        for text in [
            "",
            "EXT4-fs (",
            "EXT4-fs (dm-1)",
            "EXT4-fs (dm-1):",
            "EXT4-fs (dm-1): failed to convert unwritten",
            "EXT4-fs (dm-1 ): failed to convert unwritten extents to written extents",
            "EXT4-fs (dm-1): potential data loss! failed to convert unwritten extents to written extents",
            " EXT4-fs (dm-1): failed to convert unwritten extents to written extents",
            "EXT4-fs (dm-0): failed to convert unwritten extents to written extents -- dm-1",
            "EXT4-fs (dm-10): failed to convert unwritten extents to written extents",
            "\u{fffd}EXT4-fs (dm-1): failed to convert unwritten extents to written extents",
        ] {
            assert!(!unwritten_extent_reported(text, "dm-1"), "{text:?}");
        }
    }

    #[test]
    fn a_record_gives_the_text_between_its_header_and_its_first_newline() {
        let record = format!("0,1234,34640654,-;{UNWRITTEN}\n SUBSYSTEM=block\n DEVICE=b253:1\n");
        assert_eq!(record_text(record.as_bytes()), Some(UNWRITTEN));
        assert_eq!(
            record_text(format!("2,7,1,c,caller=T12;{UNWRITTEN}").as_bytes()),
            Some(UNWRITTEN)
        );
        assert_eq!(record_text(b"6,1,2,-;"), Some(""));
        assert_eq!(
            record_text(format!("7,1,2,-;{UNWRITTEN}\n").as_bytes()),
            Some(UNWRITTEN)
        );
        for forged in ["8", "12", "14", "4294967295", "4294967296", "", "-1", "x"] {
            assert_eq!(
                record_text(format!("{forged},1,2,-;{UNWRITTEN}\n").as_bytes()),
                None,
                "{forged:?}"
            );
        }
        assert_eq!(record_text(format!(";{UNWRITTEN}\n").as_bytes()), None);
        assert_eq!(record_text(b"no header at all\n"), None);
        assert_eq!(record_text(b""), None);
        assert_eq!(record_text(b"6,1,2,-;\xff\xfe\n"), None);
    }

    #[derive(Default)]
    struct Script {
        reads: VecDeque<io::Result<Vec<u8>>>,
        reads_done: usize,
        seeks_to_end: usize,
    }

    impl Script {
        fn record(&mut self, text: &str) {
            let sequence = self.reads.len();
            self.reads
                .push_back(Ok(format!("3,{sequence},1000,-;{text}\n").into_bytes()));
        }

        fn error(&mut self, kind: ErrorKind) {
            self.reads.push_back(Err(io::Error::from(kind)));
        }
    }

    impl Read for Script {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.reads_done += 1;
            let record = self
                .reads
                .pop_front()
                .unwrap_or_else(|| Err(io::Error::from(ErrorKind::WouldBlock)))?;
            let length = record.len().min(buffer.len());
            buffer[..length].copy_from_slice(&record[..length]);
            Ok(length)
        }
    }

    impl Seek for Script {
        fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
            assert_eq!(position, SeekFrom::End(0));
            self.seeks_to_end += 1;
            self.reads.clear();
            Ok(0)
        }
    }

    fn log() -> KernelLog<Script> {
        KernelLog::at_end(Script::default()).unwrap()
    }

    #[test]
    fn a_message_for_a_watched_device_goes_to_its_node_alone() {
        let mut log = log();
        log.watch(0, "dm-1").unwrap();
        log.watch(1, "dm-3").unwrap();
        log.source.record(&UNWRITTEN.replace("dm-1", "dm-3"));
        assert!(log.take(1).unwrap());
        assert!(!log.take(0).unwrap());
        log.watch(0, "dm-1").unwrap();
        log.source.record(UNWRITTEN);
        assert!(log.take(0).unwrap());
        assert!(!log.take(0).unwrap());
    }

    #[test]
    fn only_messages_that_arrive_while_a_watch_is_open_count() {
        let mut log = log();
        log.source.record(UNWRITTEN);
        log.watch(0, "dm-1").unwrap();
        log.stop(0).unwrap();
        log.source.record(UNWRITTEN);
        log.watch(1, "dm-1").unwrap();
        assert!(!log.take(0).unwrap());
        log.source.record(UNWRITTEN);
        log.stop(1).unwrap();
        assert!(log.take(1).unwrap());
    }

    #[test]
    fn a_watch_reopened_for_a_node_starts_empty_on_its_new_device() {
        let mut log = log();
        log.watch(0, "dm-1").unwrap();
        log.source.record(UNWRITTEN);
        log.stop(0).unwrap();
        log.watch(0, "dm-4").unwrap();
        log.source.record(UNWRITTEN);
        assert!(!log.take(0).unwrap());
    }

    #[test]
    fn an_overrun_and_unparseable_records_are_skipped() {
        let mut log = log();
        log.watch(0, "dm-1").unwrap();
        log.source
            .reads
            .push_back(Ok(b"garbage without a header".to_vec()));
        log.source
            .reads
            .push_back(Ok(b"4,9,1,-;EXT4-fs (dm-1): failed to conv".to_vec()));
        log.source.error(ErrorKind::BrokenPipe);
        log.source.reads.push_back(Ok(vec![0xff; 64]));
        log.source.error(ErrorKind::Interrupted);
        log.source.record("EXT4-fs: 7 callbacks suppressed");
        log.source.record(UNWRITTEN);
        assert!(log.take(0).unwrap());
    }

    #[test]
    fn a_read_error_other_than_an_overrun_stops_the_run() {
        let mut log = log();
        log.watch(0, "dm-1").unwrap();
        log.source.error(ErrorKind::InvalidInput);
        assert!(log.take(0).unwrap_err().starts_with("/dev/kmsg: "));
    }

    #[test]
    fn a_drain_reads_a_bounded_number_of_records_then_skips_to_the_end() {
        let mut log = log();
        assert_eq!(log.source.seeks_to_end, 1);
        log.watch(0, "dm-1").unwrap();
        for _ in 0..DRAIN_RECORDS {
            log.source.record("EXT4-fs (dm-1): recovery complete");
        }
        log.source.record(UNWRITTEN);
        let before = log.source.reads_done;
        assert!(!log.take(0).unwrap());
        assert_eq!(log.source.reads_done - before, DRAIN_RECORDS);
        assert_eq!(log.source.seeks_to_end, 2);
    }

    #[test]
    fn stopping_a_closed_watch_or_an_unknown_node_reads_nothing() {
        let mut log = log();
        log.source.record(UNWRITTEN);
        log.stop(3).unwrap();
        assert_eq!(log.source.reads_done, 0);
        log.watch(0, "dm-1").unwrap();
        log.stop(0).unwrap();
        let reads = log.source.reads_done;
        log.stop(0).unwrap();
        assert!(!log.take(0).unwrap());
        assert_eq!(log.source.reads_done, reads);
    }
}
