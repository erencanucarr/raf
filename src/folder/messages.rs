use std::ffi::OsString;

use crate::folder::entry::Entry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FolderId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectoryStamp {
    pub seconds: u64,
    pub microseconds: u32,
}

#[derive(Debug)]
pub struct Failure {
    pub reason: String,
    pub not_mounted: bool,
}

#[derive(Debug)]
pub enum FolderMessage {
    Batch {
        folder: FolderId,
        generation: u64,
        entries: Vec<Entry>,
    },
    Finished {
        folder: FolderId,
        generation: u64,
        outcome: Result<Option<DirectoryStamp>, Failure>,
    },
    Revisited {
        folder: FolderId,
        generation: u64,
        stamp: Option<DirectoryStamp>,
    },
    Upserted {
        folder: FolderId,
        entry: Entry,
        stamp: Option<DirectoryStamp>,
    },
    Removed {
        folder: FolderId,
        file_name: OsString,
        stamp: Option<DirectoryStamp>,
    },
    Vanished {
        folder: FolderId,
    },
}
