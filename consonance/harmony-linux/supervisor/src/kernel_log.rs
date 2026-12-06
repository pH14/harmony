// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::{ErrorKind, Read, Seek, SeekFrom};

pub const KERNEL_LOG_PATH: &str = "/dev/kmsg";
const RECORD_BYTES: usize = 8192;
const KERNEL_FACILITY_LIMIT: u32 = 8;
const DRAIN_RECORDS: usize = 4096;
const UNWRITTEN_EXTENT: &str = "failed to convert unwritten extents to written extents";
const LOST_PAGE_WRITES: [&str; 2] = [", lost async page write", ", lost sync page write"];

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum DataLoss {
    UnwrittenExtent,
    LostPageWrite,
    JournalAbort,
}

impl DataLoss {
    pub const ALL: [Self; 3] = [
        Self::UnwrittenExtent,
        Self::LostPageWrite,
        Self::JournalAbort,
    ];

    #[must_use]
    pub fn describe(self) -> &'static str {
        match self {
            Self::UnwrittenExtent => "the guest kernel could not convert an unwritten extent",
            Self::LostPageWrite => "the guest kernel lost a buffered page write",
            Self::JournalAbort => "the guest kernel aborted the journal",
        }
    }

    #[must_use]
    pub fn reported(text: &str, device: &str) -> Option<Self> {
        if device.is_empty() {
            return None;
        }
        if let Some(rest) = text.strip_prefix("EXT4-fs (")
            && let Some((name, message)) = rest.split_once("): ")
            && name == device
            && message.starts_with(UNWRITTEN_EXTENT)
        {
            return Some(Self::UnwrittenExtent);
        }
        if let Some(rest) = text.strip_prefix("Buffer I/O error on dev ")
            && let Some((name, message)) = rest.split_once(", ")
            && name == device
            && message.starts_with("logical block ")
            && LOST_PAGE_WRITES.iter().any(|lost| message.ends_with(lost))
        {
            return Some(Self::LostPageWrite);
        }
        if let Some(rest) = text.strip_prefix("Aborting journal on device ")
            && let Some(name) = rest.strip_suffix('.')
            && journal_on(name, device)
        {
            return Some(Self::JournalAbort);
        }
        None
    }

    fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

fn journal_on(name: &str, device: &str) -> bool {
    name.strip_prefix(device).is_some_and(|rest| {
        rest.is_empty()
            || rest.strip_prefix('-').is_some_and(|inode| {
                !inode.is_empty() && inode.bytes().all(|byte| byte.is_ascii_digit())
            })
    })
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Losses(u8);

impl Losses {
    #[must_use]
    pub fn of(losses: &[DataLoss]) -> Self {
        let mut set = Self::default();
        for &loss in losses {
            set.insert(loss);
        }
        set
    }

    pub fn insert(&mut self, loss: DataLoss) {
        self.0 |= loss.bit();
    }

    #[must_use]
    pub fn contains(self, loss: DataLoss) -> bool {
        self.0 & loss.bit() != 0
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn iter(self) -> impl Iterator<Item = DataLoss> {
        DataLoss::ALL
            .into_iter()
            .filter(move |&loss| self.contains(loss))
    }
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
    losses: Losses,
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
            losses: Losses::default(),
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

    pub fn take(&mut self, node: u16) -> Result<Losses, String> {
        self.stop(node)?;
        let mut losses = Losses::default();
        for watch in self.watches.iter().filter(|watch| watch.node == node) {
            for loss in watch.losses.iter() {
                losses.insert(loss);
            }
        }
        self.watches.retain(|watch| watch.node != node);
        Ok(losses)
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
            if let Some(loss) = DataLoss::reported(text, &watch.device) {
                watch.losses.insert(loss);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DRAIN_RECORDS, DataLoss, KernelLog, Losses, record_text};
    use std::collections::VecDeque;
    use std::io::{self, ErrorKind, Read, Seek, SeekFrom};

    const UNWRITTEN: &str = "EXT4-fs (dm-1): failed to convert unwritten extents to written extents -- potential data loss!  (inode 15, error -5)";
    const LOST_ASYNC: &str =
        "Buffer I/O error on dev dm-1, logical block 33, lost async page write";
    const LOST_SYNC: &str =
        "Buffer I/O error on dev dm-1, logical block 32801, lost sync page write";
    const ABORT: &str = "Aborting journal on device dm-1-8.";

    #[test]
    fn the_real_data_loss_lines_name_their_class_and_device() {
        for (text, loss) in [
            (UNWRITTEN, DataLoss::UnwrittenExtent),
            (LOST_ASYNC, DataLoss::LostPageWrite),
            (LOST_SYNC, DataLoss::LostPageWrite),
            (ABORT, DataLoss::JournalAbort),
            ("Aborting journal on device dm-1.", DataLoss::JournalAbort),
        ] {
            assert_eq!(DataLoss::reported(text, "dm-1"), Some(loss), "{text}");
            for other in ["dm-0", "dm-11", "dm-", ""] {
                assert_eq!(DataLoss::reported(text, other), None, "{text} on {other}");
            }
        }
    }

    #[test]
    fn the_other_real_io_lines_report_no_data_loss() {
        for text in [
            "EXT4-fs warning (device dm-1): ext4_end_bio:368: I/O error 10 writing to inode 15 starting block 4151)",
            "Buffer I/O error on device dm-1, logical block 4151",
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
            assert_eq!(DataLoss::reported(text, "dm-1"), None, "{text}");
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
            "Buffer I/O error on dev dm-1",
            "Buffer I/O error on dev dm-1, lost async page write",
            "Buffer I/O error on dev dm-1, logical block 33, lost async page write and more",
            "Buffer I/O error on dev dm-10, logical block 33, lost async page write",
            "Buffer I/O error on dev dm-0, logical block 33, dm-1, lost async page write",
            "Aborting journal on device dm-1-8",
            "Aborting journal on device dm-1-.",
            "Aborting journal on device dm-1-8x.",
            "Aborting journal on device dm-12-8.",
            "Aborting journal on device dm-1--8.",
            "Aborting journal on device .",
            "\u{fffd}EXT4-fs (dm-1): failed to convert unwritten extents to written extents",
        ] {
            assert_eq!(DataLoss::reported(text, "dm-1"), None, "{text:?}");
        }
    }

    #[test]
    fn a_record_gives_the_text_between_its_header_and_its_first_newline() {
        let record = format!("0,1234,34640654,-;{UNWRITTEN}\n SUBSYSTEM=block\n DEVICE=b253:1\n");
        assert_eq!(record_text(record.as_bytes()), Some(UNWRITTEN));
        assert_eq!(
            record_text(format!("2,7,1,c,caller=T12;{ABORT}").as_bytes()),
            Some(ABORT)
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

    #[test]
    fn a_loss_set_holds_each_class_once_in_a_fixed_order() {
        let mut losses = Losses::default();
        assert!(losses.is_empty());
        losses.insert(DataLoss::JournalAbort);
        losses.insert(DataLoss::UnwrittenExtent);
        losses.insert(DataLoss::JournalAbort);
        assert_eq!(
            losses.iter().collect::<Vec<_>>(),
            [DataLoss::UnwrittenExtent, DataLoss::JournalAbort]
        );
        assert!(!losses.contains(DataLoss::LostPageWrite));
        assert_eq!(
            losses,
            Losses::of(&[DataLoss::UnwrittenExtent, DataLoss::JournalAbort])
        );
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
        log.source.record(LOST_ASYNC);
        assert_eq!(
            log.take(1).unwrap(),
            Losses::of(&[DataLoss::UnwrittenExtent])
        );
        assert_eq!(log.take(0).unwrap(), Losses::of(&[DataLoss::LostPageWrite]));
        assert!(log.take(0).unwrap().is_empty());
    }

    #[test]
    fn only_messages_that_arrive_while_a_watch_is_open_count() {
        let mut log = log();
        log.source.record(UNWRITTEN);
        log.watch(0, "dm-1").unwrap();
        log.source.record(ABORT);
        log.stop(0).unwrap();
        log.source.record(LOST_SYNC);
        log.watch(1, "dm-1").unwrap();
        assert_eq!(log.take(0).unwrap(), Losses::of(&[DataLoss::JournalAbort]));
        assert!(log.take(1).unwrap().is_empty());
    }

    #[test]
    fn a_watch_reopened_for_a_node_starts_empty_on_its_new_device() {
        let mut log = log();
        log.watch(0, "dm-1").unwrap();
        log.source.record(UNWRITTEN);
        log.stop(0).unwrap();
        log.watch(0, "dm-4").unwrap();
        log.source.record(LOST_ASYNC);
        assert!(log.take(0).unwrap().is_empty());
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
        log.source.record(ABORT);
        assert_eq!(log.take(0).unwrap(), Losses::of(&[DataLoss::JournalAbort]));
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
        assert!(log.take(0).unwrap().is_empty());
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
        assert!(log.take(0).unwrap().is_empty());
        assert_eq!(log.source.reads_done, reads);
    }
}
