use core::fmt;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::{self, Path, PathBuf};
use std::sync::Arc;

use csv;
use serde::{Deserialize, Serialize};
use tokio::{task::JoinSet};

use crate::{spawn_set_task, get_semaphore};
use crate::items::Item;

static TRACKER_FILENAME: &'static str = ".tracker.mcmg";
// static TRACKER_SIG: &'static str = "TRACKER";

macro_rules! build_sig {
    ($sig_name:literal) => {
        concat!("[TRACKER/", $sig_name, "]")
    };
}

static ERROR_SIG: &'static str = build_sig!("ERROR");

pub static CORRUPTION_WARNING: &'static str = "WARNING: Tracker may be corrupted";

// fn print_tracker_error(msg: String)
// {
//     println!("[{ERROR_SIG} {msg}");
// }

pub enum IdType {
    General(String),
    Modrinth(String),
    Hangar(String),
}

pub struct FileIDs {
    general: Vec<String>,
    modrinth: Vec<String>,
    hangar: Vec<String>,
}

impl FileIDs {
    
    pub fn general(self) -> Vec<String> {
        self.general
    }

    pub fn modrinth(mut self) -> Vec<String> {
        self.general.extend(self.modrinth);
        self.general
    }

    pub fn hangar(mut self) -> Vec<String> {
        self.general.extend(self.hangar);
        self.general
    }

    pub fn all(mut self) -> Vec<String> {
        self.general.extend(self.modrinth);
        self.general.extend(self.hangar);
        self.general
    }
}

#[derive(Debug)]
struct IdBuilder
{
    general: Vec<String>,
    modrinth: Vec<String>,
    hangar: Vec<String>,
}
impl IdBuilder {
    fn new() -> Self
    {
        let general = Vec::<String>::new();
        let modrinth = Vec::<String>::new();
        let hangar = Vec::<String>::new();

        Self { general, modrinth, hangar }
    }

    fn add_id(&mut self, id: IdType)
    {
        match id {
            IdType::Modrinth(s) => self.modrinth.push(s),
            IdType::Hangar(s) => self.hangar.push(s),
            IdType::General(s) => self.general.push(s),
        }
    }

    fn build(self) -> FileIDs
    {
        FileIDs { modrinth: self.modrinth, general: self.general, hangar: self.hangar }
    }
}

pub fn parse_ids(filepath: &Path) -> io::Result<FileIDs> {
    
    let mut id_builder = IdBuilder::new();

    let f_in = File::open(filepath)?;
    let reader = BufReader::new(f_in);
    for line_res in reader.lines() {
        let line = line_res?;
        if let Some(c) = line.chars().nth(0) && c == '#' {
            println!("Skipping line '{line}'");
        } else if let Some(val) = parse_input_line(line){
            id_builder.add_id(val);
        }
    }

    Ok(id_builder.build())
}

pub fn parse_input_line(line: String) -> Option<IdType> {
    let mut line_iter = line.split(" ");
    let id: String = match line_iter.next() {
        Some(val) => val.to_string(),
        None => { return None; }
    };
    if let Some(val) = line_iter.next() {
        match val {
            "#hangar" => Some(IdType::Hangar(id)),
            "#modrinth" => Some(IdType::Modrinth(id)),
            _ => Some(IdType::General(id)),
        }
    } else {
        Some(IdType::General(id))
    }
}

#[derive(Debug)]
pub enum TrackerError
{
    BadEntryOp(String),
    BadPath(String),
    BadFileOp(io::Error),
    BadCsvOp(csv::Error),
}

impl fmt::Display for TrackerError
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self
        {
            Self::BadEntryOp(msg) => write!(f, "{ERROR_SIG} BadEntryOp: {msg}"),
            Self::BadPath(msg) => write!(f, "{ERROR_SIG} BadPath: {msg}"),
            Self::BadFileOp(err) => write!(f, "{ERROR_SIG} BadFileOp: {err}"),
            Self::BadCsvOp(err) => write!(f, "{ERROR_SIG} BadCsvOp: {err}"),
        }
    }
}

impl std::error::Error for TrackerError
{
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self
        {
            Self::BadFileOp(err) => Some(err),
            Self::BadCsvOp(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for TrackerError
{
    fn from(value: io::Error) -> Self {
        Self::BadFileOp(value)
    }
}

impl From<csv::Error> for TrackerError
{
    fn from(value: csv::Error) -> Self {
        Self::BadCsvOp(value)
    }
}

pub struct TrackerEntry
{
    version_id: String,
    item_id: String,
    filename: Arc<PathBuf>,
}
impl TrackerEntry
{
    pub fn new_entry(v_id: String, i_id: String, filename: PathBuf) -> Self
    {
        TrackerEntry {
            version_id: (v_id),
            item_id: i_id,
            filename: Arc::new(filename)
        }
    }
    fn filename_ref(&self) -> Arc<PathBuf>
    {
        Arc::clone(&self.filename)
    }
}

pub struct TrackerFile
{
    entries: HashMap<String, TrackerEntry>,
    filepath: PathBuf
}
impl TrackerFile
{
    pub fn build(folder: &Path) -> csv::Result<Self>
    {
        let filepath = folder.join(TRACKER_FILENAME);
        if filepath.exists()
        {
            Self::build_from_file(filepath)
        }
        else
        {
            Ok(TrackerFile { filepath, entries: HashMap::<String, TrackerEntry>::new() })
        }
    }

    fn entry(&self, key: &str) -> Option<&TrackerEntry>
    {
        self.entries.get(key)
    }

    pub fn entry_count(&self) -> usize
    {
        self.entries.len()
    }

    pub fn matches_entry(&self, item: &impl Item) -> bool
    {
        match self.entry(item.id())
        {
            Some(ent) => {
                item.version_id() == &ent.version_id
                && item.item_id() == &ent.item_id
            },
            None => false
        }
    }

    fn delete_entry_file(&self, key: &str) -> Result<(), TrackerError>
    {
        // if let Some(ent) = self.entry(key)
        //     && let Err(err) = fs::remove_file(ent.filename_ref().as_ref())
        // {
        //     print_tracker_error(format!("Failed to remove old file: {}", err));
        // }

        match self.entry(key)
        {
            Some(ent) => 
            {
                fs::remove_file(ent.filename_ref().as_ref())?;
                Ok(())
            }
            None => Err(TrackerError::BadEntryOp(format!("No entry for id {key}")))
        }
    }

    fn build_from_file(filepath: path::PathBuf) -> csv::Result<Self>
    {
        let mut entries = HashMap::<String, TrackerEntry>::new();

        let mut reader = csv::ReaderBuilder::new()
            .from_path(&filepath)?
        ;

        for result in reader.deserialize()
        {
            let record: CsvRecord = match result
            {
                Ok(r) => r,
                Err(e) => {
                    // print_tracker_error(format!("Couldn't retrieve record: {}", e));
                    eprintln!("{ERROR_SIG} Couldn't retrieve record: {e}");
                    continue;
                }
            };

            entries.insert(
                record.id,
                TrackerEntry::new_entry(record.vid, record.i_id, record.filename)
            );
        }

        Ok(TrackerFile { filepath, entries })
    }

    pub fn update(&mut self, modlist: Vec<impl Item>) -> Result<(), TrackerError>
    {
        for item in modlist
        {
            match self.delete_entry_file(item.id())
            {
                Ok(_) => (),
                Err(TrackerError::BadEntryOp(_)) => (), // ok, id not yet present
                Err(e) => {
                    // deletion may still fail, but it's better to continue anyway
                    eprintln!("{e}");
                }
            };

            self.entries.insert(item.id().to_string(), TrackerEntry::new_entry(
                item.version_id().to_string(),
                item.item_id().to_string(),
                self.filepath
                    .parent()
                    .ok_or(TrackerError::BadPath(
                        format!("Filepath '{}' has no parent", self.filepath.display())
                    ))?
                    .join(item.filename())

            ));
        };

        Ok(())
    }

    pub  async fn wipe_all_entries(&mut self) -> ()
    {
        let mut set = JoinSet::new();
        let semaphore = get_semaphore();

        for (_, value) in &self.entries
        {
            let file_clone = value.filename_ref();
            spawn_set_task(&mut set, async move {
                tokio::fs::remove_file(file_clone.as_ref()).await                
            }, Ok(()), Arc::clone(&semaphore));
        };
        while let Some(del_res) = set.join_next().await
        {
            if let Ok(Err(e)) = del_res { eprintln!("{e}") };
        };

        self.entries = HashMap::new();
    }

    pub async fn remove_entries_from_file(&mut self, keys: &Vec<String>) -> Result<(), &'static str>
    {
        let mut set = JoinSet::new();
        let semaphore = get_semaphore();

        for key in keys
        {
            match self.entries.remove(key)
            {
                Some(ent) => {
                    spawn_set_task(&mut set, async move {
                        println!("Removing file '{}'...", ent.filename.display());
                        tokio::fs::remove_file(ent.filename.as_ref()).await
                    }, Ok(()), Arc::clone(&semaphore));
                }
                None => {
                    eprintln!("ID {key} not tracked. Delete the file manually.");
                }
            }
        };

        while let Some(remove_result) = set.join_next().await
        {
            if let Ok(Err(e)) = remove_result
            {
                eprintln!("{ERROR_SIG} {e}\n{CORRUPTION_WARNING}");
            }
        };

        Ok(())
    }

    pub async fn remove_entry_and_file(&mut self, key: &str) -> Result<(), TrackerError>
    {
        // let ent = self
        //     .entries
        //     .get(key)
        //     .ok_or("ID not tracked. Delete the file manually.")?
        // ;

        // println!("Removing file '{}'...", ent.filename_ref().display());

        // if let Err(_) = tokio::fs::remove_file(ent.filename_ref().as_ref()).await
        // {
        //     return Err("File removal error");
        // }



        // self.entries.remove(key);

        let ent = self.entries
            .remove(key)
            .ok_or(TrackerError::BadEntryOp(
                format!("ID '{key}' is not tracked. Delete the file manually.")
            ))?
        ;

        println!("Removing file '{}'...", ent.filename_ref().display());

        tokio::fs::remove_file(ent.filename_ref().as_ref()).await?;

        Ok(())
    }

    pub fn write_csv(&self) -> Result<(), TrackerError>
    {
        // let mut writer = match csv::WriterBuilder::new()
        //     .from_path(&self.filepath)
        // {
        //     Ok(w) => w,
        //     Err(e) => {
        //         print_tracker_error(format!("Couldn't create tracker file: {}", e));
        //         return ()
        //     }
        // };

        let mut writer = csv::WriterBuilder::new()
            .from_path(&self.filepath)?
        ;

        for (key, val) in &self.entries
        {
            let record = CsvRefRecord{
                id: key,
                vid: &val.version_id,
                i_id: &val.item_id,
                filename: &val.filename
            };
            if let Err(e) = writer.serialize(record)
            {
                eprintln!("{ERROR_SIG} Entry for '{key}' failed to write: {e}");
            }
        };
        
        Ok(())
    }
}

#[derive(Serialize)]
struct CsvRefRecord<'a>
{
    id: &'a str,
    vid: &'a str,
    i_id: &'a str,
    filename: &'a Path,
}

#[derive(Deserialize)]
struct CsvRecord
{
    id: String,
    vid: String,
    i_id: String,
    filename: PathBuf,
}