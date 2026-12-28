//! Loading whole models.
//!
//! A CGMES model is a set of profile files; this module loads them into one dataset. The
//! one-call forms ([`Dataset::open`], [`Dataset::load`], [`Dataset::load_dir`]) give the
//! whole set or an error; [`Dataset::load_files`] reads what it can and reports the rest.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

use crate::dataset::Dataset;
use crate::error::{Diagnostic, Error, Report, Result, Rule};
use crate::header::ModelHeader;
use crate::reader::{Budget, ReadOptions, Strictness, read_header, read_into_within};
use crate::schema::Schema;

/// Outcome of loading one or more files.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct LoadReport {
    pub report: Report,
    /// Files loaded, in order, with the header each carried.
    pub files: Vec<(PathBuf, Option<ModelHeader>)>,
    /// Files that could not be read, each also reported as `CIM0022`; an archive entry
    /// appears as `archive.zip/entry.xml`.
    ///
    /// Non-empty means the dataset lacks whatever those files held: a read applies a
    /// whole document or nothing.
    pub failed: Vec<PathBuf>,
    pub objects_read: usize,
}

impl LoadReport {
    pub fn has_errors(&self) -> bool {
        self.report.has_errors()
    }
}

impl Dataset {
    /// Load a set of instance files into a new dataset.
    ///
    /// Files may be given in any order: objects are merged by mRID, so an SSH file read
    /// before its EQ file produces the same result.
    ///
    /// # Errors
    ///
    /// The first file or archive entry that cannot be read whole. Deviations a reader can
    /// tolerate are not errors and not returned here: use [`Dataset::load_files`] to see
    /// them, or to load a set in spite of a broken file.
    pub fn load<I, P>(schema: &'static Schema, paths: I) -> Result<Dataset>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let mut ds = Dataset::new(schema);
        ds.load_set(paths, &ReadOptions::lenient(), false)?;
        Ok(ds)
    }

    /// Load files into an existing dataset.
    ///
    /// All files and archive entries share one input budget
    /// ([`ReadOptions::max_input_bytes`]).
    ///
    /// # Errors
    ///
    /// [`Error::InputTooLarge`] under either strictness once
    /// the budget is spent; the dataset is then partial and must be discarded. Under
    /// [`Strictness::Strict`], the first file that cannot be read. Otherwise an unreadable
    /// file or archive entry is reported as `CIM0022`, listed in [`LoadReport::failed`],
    /// and contributes nothing: each document is applied whole or not at all.
    pub fn load_files<I, P>(&mut self, paths: I, options: &ReadOptions) -> Result<LoadReport>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        self.load_set(paths, options, options.strictness == Strictness::Lenient)
    }

    /// `keep_going` records a file that cannot be read and reads the rest.
    fn load_set<I, P>(
        &mut self,
        paths: I,
        options: &ReadOptions,
        keep_going: bool,
    ) -> Result<LoadReport>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let budget = Budget::new(options);
        let mut out = LoadReport::default();
        for path in paths {
            let path = path.as_ref();
            match self.load_file_within(path, options, &budget, keep_going) {
                Ok(one) => {
                    out.report.extend(one.report);
                    out.files.extend(one.files);
                    out.failed.extend(one.failed);
                    out.objects_read += one.objects_read;
                }
                // Except the budget: a partial model must not pass as a success.
                Err(e) if keep_going && !budget.tripped() => {
                    out.failed.push(path.to_path_buf());
                    out.report.push(unreadable(
                        &e,
                        path.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string()),
                    ));
                }
                Err(e) => return Err(e),
            }
        }
        self.shrink_to_fit();
        Ok(out)
    }

    /// Load one instance file, or every instance file inside a zip archive.
    pub fn load_file(&mut self, path: &Path, options: &ReadOptions) -> Result<LoadReport> {
        self.load_file_within(
            path,
            options,
            &Budget::new(options),
            options.strictness == Strictness::Lenient,
        )
    }

    fn load_file_within(
        &mut self,
        path: &Path,
        options: &ReadOptions,
        budget: &Budget,
        #[cfg_attr(not(feature = "zip"), allow(unused_variables))] keep_going: bool,
    ) -> Result<LoadReport> {
        if is_zip(path) {
            #[cfg(feature = "zip")]
            return self.load_zip_within(path, options, budget, keep_going);
            #[cfg(not(feature = "zip"))]
            return Err(no_zip(path));
        }

        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let file = open_file(path)?;
        let outcome = read_into_within(
            self,
            BufReader::with_capacity(1 << 16, file),
            name.as_deref(),
            options,
            budget,
        )?;

        let mut report = LoadReport {
            report: outcome.report,
            objects_read: outcome.objects_read,
            files: vec![(path.to_path_buf(), outcome.header.clone())],
            failed: Vec::new(),
        };
        // The reader registers the header itself, so objects record their source file.
        if outcome.header.is_none() {
            report.report.push(
                Diagnostic::warning(Rule::MalformedHeader, "file has no md:FullModel header")
                    .with_source(name.unwrap_or_default()),
            );
        }
        Ok(report)
    }

    /// Load every instance file under a directory, in sorted order.
    ///
    /// Model sets usually ship as directories; to name files individually use
    /// [`Dataset::load`], whose errors this shares.
    pub fn load_dir(schema: &'static Schema, dir: impl AsRef<Path>) -> Result<Dataset> {
        Dataset::load(schema, model_files(dir.as_ref())?)
    }

    /// Load a model set, reading its vintage out of the files themselves.
    ///
    /// `path` is a directory, a zip archive or a single instance file; the schema comes
    /// from the namespace declarations (see [`detect_vintage`]). Use [`Dataset::load_dir`]
    /// or [`Dataset::load`] to state the vintage explicitly.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when `path` cannot be read,
    /// [`Error::UnknownVintage`] when no file under it
    /// declares a vocabulary this build has a feature for, and those of [`Dataset::load`].
    ///
    /// ```no_run
    /// # fn main() -> cim_kit::Result<()> {
    /// let grid = cim_kit::Dataset::open("MicroGrid-BE")?;
    /// println!("{} objects", grid.len());
    /// # Ok(()) }
    /// ```
    pub fn open(path: impl AsRef<Path>) -> Result<Dataset> {
        let path = path.as_ref();
        let files = model_files(path)?;
        let schema = detect_vintage(&files).ok_or_else(|| crate::error::Error::UnknownVintage {
            path: path.display().to_string(),
            known: crate::VINTAGES.iter().map(|s| s.vintage).collect(),
        })?;
        Dataset::load(schema, &files)
    }

    /// Read only the headers of a set of files, without loading their objects.
    ///
    /// For deciding what to load: headers declare profiles and dependencies. An archive
    /// gives one entry per document in it.
    pub fn peek_headers<I, P>(
        schema: &'static Schema,
        paths: I,
    ) -> Result<Vec<(PathBuf, Option<ModelHeader>)>>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let mut out = Vec::new();
        for path in paths {
            let path = path.as_ref();
            if is_zip(path) {
                #[cfg(feature = "zip")]
                {
                    let mut archive = Archive::open(path)?;
                    for name in std::mem::take(&mut archive.names) {
                        let header = read_header(schema, archive.entry(&name)?, Some(&name))
                            .map_err(|e| in_archive(path, &name, e))?;
                        out.push((path.join(&name), header));
                    }
                    continue;
                }
                #[cfg(not(feature = "zip"))]
                return Err(no_zip(path));
            }
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            let header = read_header(schema, BufReader::new(open_file(path)?), name.as_deref())?;
            out.push((path.to_path_buf(), header));
        }
        Ok(out)
    }
}

fn is_zip(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

#[cfg(not(feature = "zip"))]
fn no_zip(path: &Path) -> Error {
    Error::not_cim(format!(
        "{} is a zip archive; enable the `zip` feature to read it",
        path.display()
    ))
}

/// An I/O error that says which file it is about.
pub(crate) fn at(path: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

fn open_file(path: &Path) -> Result<File> {
    Ok(File::open(path).map_err(|e| at(path, e))?)
}

/// The schema vintage a set of inputs declares, taken from the first file that answers.
///
/// Files that cannot be read or are unrecognised are skipped, so one broken file does not
/// decide the vintage of the rest.
pub fn detect_vintage<I, P>(paths: I) -> Option<&'static Schema>
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    paths.into_iter().find_map(|p| detect_file(p.as_ref()))
}

/// The schema vintage a file declares, or `None` if it cannot be read or is unrecognised.
///
/// A zip archive answers with its first entry that does.
pub fn detect_file(path: &Path) -> Option<&'static Schema> {
    #[cfg(feature = "zip")]
    if is_zip(path) {
        let mut archive = Archive::open(path).ok()?;
        return std::mem::take(&mut archive.names).iter().find_map(|name| {
            crate::reader::sniff(archive.entry(name).ok()?)
                .ok()
                .flatten()
        });
    }
    let file = File::open(path).ok()?;
    crate::reader::sniff(BufReader::new(file)).ok().flatten()
}

/// Every CIM input under `path`, sorted so that a load is reproducible.
///
/// A plain file is returned as itself whatever its name; a directory is walked recursively
/// for `.xml` files, and `.zip` files when the `zip` feature is on. An empty result means
/// the directory holds none.
///
/// # Errors
///
/// `path` does not exist, or a directory under it cannot be listed.
pub fn instance_files(path: impl AsRef<Path>) -> Result<Vec<PathBuf>> {
    fn walk(dir: &Path, seen: &mut HashSet<PathBuf>, out: &mut Vec<PathBuf>) -> io::Result<()> {
        // A symbolic link may lead back up.
        if !seen.insert(dir.canonicalize().map_err(|e| at(dir, e))?) {
            return Ok(());
        }
        for entry in std::fs::read_dir(dir).map_err(|e| at(dir, e))? {
            let p = entry.map_err(|e| at(dir, e))?.path();
            let is_input = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("xml"))
                || (cfg!(feature = "zip") && is_zip(&p));
            if p.is_dir() {
                walk(&p, seen, out)?;
            } else if is_input {
                out.push(p);
            }
        }
        Ok(())
    }

    let path = path.as_ref();
    if !std::fs::metadata(path).map_err(|e| at(path, e))?.is_dir() {
        return Ok(vec![path.to_path_buf()]);
    }
    let mut out = Vec::new();
    walk(path, &mut HashSet::new(), &mut out)?;
    out.sort();
    Ok(out)
}

/// [`instance_files`], where finding none is an error.
fn model_files(path: &Path) -> Result<Vec<PathBuf>> {
    let files = instance_files(path)?;
    if files.is_empty() {
        return Err(Error::not_cim(format!(
            "no CIM/XML files under {}",
            path.display()
        )));
    }
    Ok(files)
}

// ---------------------------------------------------------------------------
// Zip archives
// ---------------------------------------------------------------------------

#[cfg(feature = "zip")]
impl Dataset {
    /// Load every CIM/XML entry in a zip archive.
    ///
    /// Entries are read in name order and share one input budget.
    pub fn load_zip(&mut self, path: &Path, options: &ReadOptions) -> Result<LoadReport> {
        let keep_going = options.strictness == Strictness::Lenient;
        self.load_zip_within(path, options, &Budget::new(options), keep_going)
    }

    fn load_zip_within(
        &mut self,
        path: &Path,
        options: &ReadOptions,
        budget: &Budget,
        keep_going: bool,
    ) -> Result<LoadReport> {
        let mut archive = Archive::open(path)?;
        let mut out = LoadReport::default();
        // An entry whose name cannot be decoded is not read.
        for e in std::mem::take(&mut archive.undecodable) {
            if !keep_going {
                return Err(Error::Zip(format!("{}: {e}", path.display())));
            }
            out.failed.push(path.to_path_buf());
            out.report.push(
                Diagnostic::error(Rule::UnreadableFile, e).with_source(path.display().to_string()),
            );
        }
        for name in std::mem::take(&mut archive.names) {
            // Decompressed bytes are metered as parsed; the archive's size fields are not
            // trusted.
            let read = archive
                .entry(&name)
                .and_then(|entry| read_into_within(self, entry, Some(&name), options, budget))
                .map_err(|e| in_archive(path, &name, e));
            match read {
                Ok(outcome) => {
                    out.report.extend(outcome.report);
                    out.objects_read += outcome.objects_read;
                    out.files.push((PathBuf::from(&name), outcome.header));
                }
                // An entry is a file of the set.
                Err(e) if keep_going && !budget.tripped() => {
                    out.failed.push(path.join(&name));
                    out.report.push(unreadable(&e, name));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }
}

/// An open archive and the CIM/XML documents in it, by name.
#[cfg(feature = "zip")]
struct Archive {
    path: PathBuf,
    zip: zip::ZipArchive<BufReader<File>>,
    /// In name order, so that a load is reproducible.
    names: Vec<String>,
    undecodable: Vec<String>,
}

#[cfg(feature = "zip")]
impl Archive {
    fn open(path: &Path) -> Result<Archive> {
        let zip = zip::ZipArchive::new(BufReader::new(open_file(path)?))
            .map_err(|e| Error::Zip(format!("{}: {e}", path.display())))?;
        let (mut names, mut undecodable) = (Vec::new(), Vec::new());
        for name in zip.file_names() {
            match name {
                Ok(n) if n.to_ascii_lowercase().ends_with(".xml") => names.push(n.into_owned()),
                Ok(_) => {}
                Err(e) => undecodable.push(format!("an entry name could not be decoded: {e}")),
            }
        }
        names.sort();
        Ok(Archive {
            path: path.to_path_buf(),
            zip,
            names,
            undecodable,
        })
    }

    fn entry(&mut self, name: &str) -> Result<impl io::BufRead + '_> {
        let entry = self
            .zip
            .by_name(name)
            .map_err(|e| Error::Zip(format!("{}: {name}: {e}", self.path.display())))?;
        Ok(BufReader::with_capacity(1 << 16, entry))
    }
}

/// An I/O failure inside an entry is the archive's.
#[cfg(feature = "zip")]
fn in_archive(path: &Path, name: &str, e: Error) -> Error {
    match e {
        Error::Io(io) => Error::Zip(format!("{}: {name}: {io}", path.display())),
        other => other,
    }
}

/// The `CIM0022` finding for a file a lenient load could not read.
fn unreadable(e: &Error, source: String) -> Diagnostic {
    let d = Diagnostic::error(Rule::UnreadableFile, e.detail()).with_source(source);
    match e.position() {
        Some(at) => d.with_position(at),
        None => d,
    }
}
