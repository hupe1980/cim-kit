//! Saving whole models: per profile, or as the file set the model was read from.

use std::collections::HashSet;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use crate::dataset::{Dataset, ObjectId};
use crate::error::Result;
use crate::header::{ModelHeader, ModelKind};
use crate::schema::{ProfileId, ProfileMask};
use crate::writer::{HeaderSource, WriteOptions, object_profiles, write_profile};

/// Outcome of saving a model.
#[derive(Debug, Default)]
#[must_use = "`unwritten` says whether the whole model was saved"]
#[non_exhaustive]
pub struct SaveReport {
    /// The files written, or for [`Dataset::save_zip`] the archive's entries.
    pub written: Vec<PathBuf>,
    /// Loaded files not written back, because their header declares no profile this schema
    /// recognises.
    pub skipped: Vec<String>,
    /// Objects that no file holds, or not with all their values.
    ///
    /// Non-zero means the save is incomplete: no output file serves a profile they need.
    pub unwritten: usize,
}

impl SaveReport {
    /// Whether every object was written with every value.
    pub fn is_complete(&self) -> bool {
        self.unwritten == 0
    }
}

/// An output file of [`Dataset::save_as_loaded`], and what goes into it.
struct Target {
    header: usize,
    profiles: ProfileMask,
    /// Each object, and whether the file introduced it, where the file held it.
    entries: Vec<(ObjectId, Option<bool>)>,
}

impl Dataset {
    /// Write one profile of this dataset to a file.
    ///
    /// Without a `header`, a conforming one is derived.
    pub fn save_profile(
        &self,
        path: &Path,
        profile: ProfileId,
        header: Option<ModelHeader>,
    ) -> Result<()> {
        let options = match header {
            Some(h) => WriteOptions::default().with_header(h),
            None => WriteOptions::default(),
        };
        write_profile(self, profile, create(path)?, &options)
    }

    /// Write every profile the dataset carries data for, into `dir`, one file each.
    ///
    /// Files are named `<stem>_<KEYWORD>.xml`. Use [`Dataset::save_as_loaded`] to reproduce
    /// the file set the model was read from.
    pub fn save_all_profiles(&self, dir: &Path, stem: &str) -> Result<SaveReport> {
        std::fs::create_dir_all(dir)?;
        self.save_profiles(stem, |name, profile, header| {
            let path = dir.join(name);
            self.save_profile(&path, profile, Some(header))?;
            Ok(path)
        })
    }

    /// Write every profile the dataset carries data for into one zip archive.
    #[cfg(feature = "zip")]
    pub fn save_zip(&self, path: &Path, stem: &str) -> Result<SaveReport> {
        use std::io::Write;

        use crate::error::Error;
        let failed = |e: zip::result::ZipError| Error::Zip(format!("{}: {e}", path.display()));

        let mut archive = zip::ZipWriter::new(create(path)?);
        let report = self.save_profiles(stem, |name, profile, header| {
            archive
                .start_file(name, zip::write::SimpleFileOptions::default())
                .map_err(failed)?;
            let options = WriteOptions::default().with_header(header);
            write_profile(self, profile, &mut archive, &options)?;
            Ok(PathBuf::from(name))
        })?;
        archive.finish().map_err(failed)?.flush()?;
        Ok(report)
    }

    fn save_profiles(
        &self,
        stem: &str,
        mut save: impl FnMut(&str, ProfileId, ModelHeader) -> Result<PathBuf>,
    ) -> Result<SaveReport> {
        let schema = self.schema();
        let mut out = SaveReport::default();
        let mut carried: ProfileMask = 0;
        for (_, o) in self.iter() {
            let by = object_profiles(schema, o);
            carried |= by;
            let homeless =
                |s: &crate::object::Slot| schema.effective_profiles(s.attr, s.profiles) == 0;
            if by == 0 || o.slots().iter().any(homeless) {
                out.unwritten += 1;
            }
        }
        // Once per export, not per profile: it walks the whole model.
        let content = self.content_id();
        for i in 0..schema.profiles.len() {
            let profile = ProfileId(i as u16);
            if carried & profile.mask() == 0 {
                continue;
            }
            let header = crate::writer::derive_header_with(schema, profile.mask(), &content);
            let name = format!("{stem}_{}.xml", schema.profile(profile).keyword);
            out.written.push(save(&name, profile, header)?);
        }
        Ok(out)
    }

    /// Write the model back out as the file set it was read from.
    ///
    /// One output file per loaded header, carrying that header, its profiles, and the
    /// objects read from that file in the form (`rdf:ID` or `rdf:about`) it used. Values set
    /// since go to a file serving their profile: one of the object's own modelling
    /// authority where there is one, else the first.
    ///
    /// A header with no profile this schema knows is not written and named in
    /// [`SaveReport::skipped`]; what no file could take is counted in
    /// [`SaveReport::unwritten`]. [`Dataset::save_all_profiles`] needs no loaded files.
    pub fn save_as_loaded(&self, dir: &Path) -> Result<SaveReport> {
        std::fs::create_dir_all(dir)?;
        let schema = self.schema();
        let mut out = SaveReport::default();

        let mut targets: Vec<Target> = Vec::new();
        for (i, h) in self.headers().iter().enumerate() {
            let profiles = h.profile_mask(schema);
            // A change file's content is its statements, whatever its header declares.
            if profiles == 0 && h.kind == ModelKind::Full {
                out.skipped
                    .push(h.source.clone().unwrap_or_else(|| format!("header {i}")));
                continue;
            }
            targets.push(Target {
                header: i,
                profiles,
                entries: self
                    .source_entries(i)
                    .map(|(id, introduced)| (id, Some(introduced)))
                    .collect(),
            });
        }
        out.unwritten = self.place(&mut targets);

        let mut used = HashSet::new();
        for t in targets {
            let header = &self.headers()[t.header];
            let name = unique_name(
                header
                    .source
                    .as_deref()
                    .and_then(output_file_name)
                    .unwrap_or_else(|| format!("model_{}.xml", t.header)),
                &mut used,
            );
            let options = WriteOptions {
                profiles: t.profiles,
                header: HeaderSource::Given(Box::new(header.clone())),
                ..Default::default()
            };
            let path = dir.join(&name);
            if header.kind == ModelKind::Difference {
                // Matched by identifier, else by source document: a `dm:DifferenceModel` may
                // lack `rdf:about`.
                let by = |same: fn(&ModelHeader, &ModelHeader) -> bool| {
                    self.differences()
                        .iter()
                        .find(move |d| same(&d.header, header))
                };
                let diff = by(|a, b| a.id.is_some() && a.id == b.id)
                    .or_else(|| by(|a, b| a.source.is_some() && a.source == b.source));
                let Some(diff) = diff else {
                    out.skipped
                        .push(format!("{name}: difference statements were not retained"));
                    continue;
                };
                crate::writer::write_difference(schema, diff, create(&path)?, &options)?;
            } else {
                let entries = t.entries.into_iter();
                crate::writer::write_entries(self, entries, create(&path)?, &options)?;
            }
            out.written.push(path);
        }
        Ok(out)
    }

    /// Give every value the files do not already carry a file that can. Returns how many
    /// objects have one no file can.
    fn place(&self, targets: &mut [Target]) -> usize {
        let schema = self.schema();
        let authority = |t: &Target| self.headers()[t.header].modeling_authority_set.as_deref();
        // Per object, the profiles of the files that hold it, and the file it belongs to:
        // the one introducing it, else the first.
        let mut reach: Vec<ProfileMask> = vec![0; self.slot_count()];
        let mut owner: Vec<Option<usize>> = vec![None; self.slot_count()];
        for (n, t) in targets.iter().enumerate() {
            for (id, introduced) in &t.entries {
                reach[id.index()] |= t.profiles;
                let owner = &mut owner[id.index()];
                if owner.is_none() || *introduced == Some(true) {
                    *owner = Some(n);
                }
            }
        }
        let mut unwritten = 0;
        for (id, o) in self.iter() {
            let reach = &mut reach[id.index()];
            // Each missing profile set: the value's home first, then anywhere it may go.
            let mut wanted: Vec<(ProfileMask, ProfileMask)> = Vec::new();
            if *reach == 0 && o.is_empty() {
                let by = object_profiles(schema, o);
                wanted.push((by, by));
            }
            for s in o.slots() {
                let may = schema.effective_profiles(s.attr, s.profiles);
                if may & *reach == 0 {
                    wanted.push((schema.home_profiles(o.class(), s.attr, s.profiles), may));
                }
            }
            let mut complete = true;
            for (home, may) in wanted {
                if may & *reach != 0 {
                    continue;
                }
                let own = owner[id.index()].and_then(|n| authority(&targets[n]));
                let find = |mask: ProfileMask, own_only: bool| {
                    targets.iter().position(|t| {
                        t.profiles & mask != 0
                            && self.headers()[t.header].kind == ModelKind::Full
                            && (!own_only || own.is_some() && authority(t) == own)
                    })
                };
                match find(home, true)
                    .or_else(|| find(home, false))
                    .or_else(|| find(may, false))
                {
                    Some(t) => {
                        targets[t].entries.push((id, None));
                        *reach |= targets[t].profiles;
                    }
                    None => complete = false,
                }
            }
            unwritten += usize::from(!complete);
        }
        unwritten
    }
}

fn create(path: &Path) -> Result<BufWriter<File>> {
    let file = File::create(path).map_err(|e| crate::load::at(path, e))?;
    Ok(BufWriter::with_capacity(1 << 16, file))
}

/// The file name to write a header's model back to, confined to the output directory.
///
/// A zip entry name is chosen by the archive's author and may contain separators or `..`
/// (zip-slip), so only the final component is kept, and only when it is an ordinary name.
fn output_file_name(source: &str) -> Option<String> {
    let candidate = Path::new(source).file_name()?.to_str()?;
    let plain = !candidate.is_empty()
        && candidate != "."
        && candidate != ".."
        && !candidate.contains(['/', '\\', '\0', ':']);
    plain.then(|| candidate.to_owned())
}

/// Give `name` a suffix if `used` already holds it, and record the result, so no output
/// file overwrites another. Compared without case, as macOS and Windows file systems do.
fn unique_name(name: String, used: &mut HashSet<String>) -> String {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name.as_str(), String::new()),
    };
    let mut candidate = name.clone();
    let mut n = 1;
    while !used.insert(candidate.to_lowercase()) {
        n += 1;
        candidate = format!("{stem}_{n}{ext}");
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::{output_file_name, unique_name};

    #[test]
    fn two_files_wanting_one_name_get_two_files() {
        // A merged common grid model assembled from `BE/EQ.xml` and `NL/EQ.xml`: only the
        // final component survives the traversal guard, so both headers ask for `EQ.xml`.
        let mut used = std::collections::HashSet::new();
        assert_eq!(unique_name("EQ.xml".into(), &mut used), "EQ.xml");
        assert_eq!(unique_name("EQ.xml".into(), &mut used), "EQ_2.xml");
        assert_eq!(unique_name("EQ.xml".into(), &mut used), "EQ_3.xml");
        assert_eq!(unique_name("SSH.xml".into(), &mut used), "SSH.xml");
        assert_eq!(unique_name("ssh.XML".into(), &mut used), "ssh_2.XML");
        // A name without an extension still gets a distinct one.
        assert_eq!(unique_name("model".into(), &mut used), "model");
        assert_eq!(unique_name("model".into(), &mut used), "model_2");
        // And a collision with an already-suffixed name keeps counting rather than looping.
        assert_eq!(unique_name("EQ_2.xml".into(), &mut used), "EQ_2_2.xml");
    }

    #[test]
    fn an_export_never_escapes_its_output_directory() {
        // A header's source is the name of the document it was read from, and for a zip
        // archive that name is chosen by whoever built the archive.
        assert_eq!(output_file_name("EQ.xml").as_deref(), Some("EQ.xml"));
        assert_eq!(
            output_file_name("model/EQ.xml").as_deref(),
            Some("EQ.xml"),
            "a nested archive entry keeps only its file name"
        );
        assert_eq!(
            output_file_name("../../../etc/cron.d/pwn").as_deref(),
            Some("pwn")
        );
        assert_eq!(output_file_name("/etc/passwd").as_deref(), Some("passwd"));
        for hostile in ["..", ".", "", "/", "..\\..\\evil.xml", "a\0b", "C:evil.xml"] {
            assert_eq!(output_file_name(hostile), None, "{hostile:?}");
        }
    }
}
