// SPDX-License-Identifier: Apache-2.0 OR MIT
use crate::{
	error::{invalid_path, Error, Result},
	header::{is_plain_name, FileIntegrity, FileLocation, Header},
};
use std::{
	borrow::Cow,
	collections::BTreeMap,
	path::{Component, Path, PathBuf},
};

/// Linux can't open a path longer than this anyway. Every child stores its full
/// path, so without a limit one giant folder name gets copied per child.
const MAX_PATH_LEN: usize = 4096;

/// An AsarReader is a struct that takes an asar [`Header`] and its offset,
/// and reads the files specified in the header from the given byte buffer.
///
/// The lifetime of the [`AsarReader`] is tied to the lifetime of the byte
/// buffer that it reads from.
///
/// If the `check-integrity-on-read` feature is enabled, then the [`AsarReader`]
/// will check file integrity when reading an archive, and error out if any
/// integrity check fails.
///
/// ## Example
///
/// ```rust,no_run
/// use asar::{AsarReader, Header, Result};
/// use std::fs;
///
/// fn main() -> Result<()> {
/// 	let asar_file = fs::read("archive.asar")?;
/// 	let reader = AsarReader::new(&asar_file, None)?;
///
/// 	println!("There are {} files in archive.asar", reader.files().len());
/// 	Ok(())
/// }
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct AsarReader<'a> {
	header: Header,
	directories: BTreeMap<PathBuf, Vec<PathBuf>>,
	files: BTreeMap<PathBuf, AsarFile<'a>>,
	symlinks: BTreeMap<PathBuf, PathBuf>,
	asar_path: Option<PathBuf>,
}

impl<'a> AsarReader<'a> {
	/// Parse and read an asar archive from a byte buffer.
	///
	/// If you care about unpacked files, pass a `asar_path` containing the path
	/// to the asar archive.
	///
	/// ## Example
	///
	/// ```rust,no_run
	/// use asar::{AsarReader, Header};
	/// use std::{fs, path::PathBuf};
	///
	/// let asar_file = fs::read("archive.asar")?;
	/// let asar = AsarReader::new(&asar_file, PathBuf::from("./archive.asar"))?;
	/// # Ok::<(), asar::Error>(())
	/// ```
	pub fn new(data: &'a [u8], asar_path: impl Into<Option<PathBuf>>) -> Result<Self> {
		let (header, offset) = Header::read(&mut &data[..])?;
		Self::new_from_header(header, offset, data, asar_path)
	}

	/// Read an asar archive from a byte buffer, using the given header and
	/// offset.
	///
	/// If you care about unpacked files, pass a `asar_path` containing the path
	/// to the asar archive.
	///
	/// ## Example
	///
	/// ```rust,no_run
	/// use asar::{AsarReader, Header};
	/// use std::fs;
	///
	/// let asar_file = fs::read("archive.asar")?;
	/// let (header, offset) = Header::read(&mut &asar_file[..])?;
	/// let asar = AsarReader::new_from_header(header, offset, &asar_file, None)?;
	/// # Ok::<(), asar::Error>(())
	/// ```
	pub fn new_from_header(
		header: Header,
		offset: usize,
		data: &'a [u8],
		asar_path: impl Into<Option<PathBuf>>,
	) -> Result<Self> {
		let mut files = BTreeMap::new();
		let mut directories = BTreeMap::new();
		let mut symlinks = BTreeMap::new();
		let asar_path = asar_path.into();
		recursive_read(
			PathBuf::new(),
			&mut files,
			&mut directories,
			&mut symlinks,
			&header,
			offset,
			data,
			asar_path.as_deref(),
		)?;
		Ok(Self {
			header,
			files,
			directories,
			symlinks,
			asar_path,
		})
	}

	/// Gets all files in the asar.
	///
	/// ## Example
	///
	/// ```rust,no_run
	/// # use std::fs;
	/// use asar::AsarReader;
	///
	/// # let asar_file = fs::read("archive.asar")?;
	/// # let asar = AsarReader::new(&asar_file, None)?;
	/// for (path, file_info) in asar.files() {
	/// 	println!("file {}", path.display());
	/// 	println!("\t{} bytes", file_info.data().len());
	/// 	println!(
	/// 		"\thash: {}",
	/// 		hex::encode(file_info.integrity().unwrap().hash())
	/// 	);
	/// }
	/// # Ok::<(), asar::Error>(())
	/// ```
	#[inline]
	pub const fn files(&self) -> &BTreeMap<PathBuf, AsarFile<'a>> {
		&self.files
	}

	/// Gets all directories in the asar.
	///
	/// ## Example
	///
	/// ```rust,no_run
	/// # use std::fs;
	/// use asar::AsarReader;
	///
	/// # let asar_file = fs::read("archive.asar")?;
	/// # let asar = AsarReader::new(&asar_file, None)?;
	/// for (path, contents) in asar.directories() {
	/// 	println!("dir {}", path.display());
	/// 	for file in contents {
	/// 		println!("\tfile {}", file.display());
	/// 	}
	/// }
	/// # Ok::<(), asar::Error>(())
	/// ```
	#[inline]
	pub const fn directories(&self) -> &BTreeMap<PathBuf, Vec<PathBuf>> {
		&self.directories
	}

	/// Gets all symbolic links in the asar, with targets relative to the root
	/// of the archive.
	///
	/// Targets are **not** checked. Refuse absolute ones and any with `..`
	/// before creating a link on disk.
	///
	/// ## Example
	///
	/// ```rust,no_run
	/// # use std::fs;
	/// use asar::AsarReader;
	///
	/// # let asar_file = fs::read("archive.asar")?;
	/// # let asar = AsarReader::new(&asar_file, None)?;
	/// for (path, link) in asar.symlinks() {
	/// 	println!("file {}", path.display());
	/// 	println!("\tlink {}", link.display());
	/// }
	/// # Ok::<(), asar::Error>(())
	/// ```
	#[inline]
	pub const fn symlinks(&self) -> &BTreeMap<PathBuf, PathBuf> {
		&self.symlinks
	}

	/// Gets information about a file.
	///
	/// ## Example
	///
	/// ```rust,no_run
	/// # use std::fs;
	/// use asar::AsarReader;
	/// use std::path::Path;
	///
	/// # let asar_file = fs::read("archive.asar")?;
	/// # let asar = AsarReader::new(&asar_file, None)?;
	/// let file_info = asar.read(Path::new("hello.txt")).unwrap();
	/// println!("hello.txt is {} bytes", file_info.data().len());
	/// # Ok::<(), asar::Error>(())
	/// ```
	pub fn read(&self, path: &Path) -> Option<&AsarFile<'_>> {
		let mut path = path.to_path_buf();
		// same cap as electron, so links that go in circles don't spin forever
		for _ in 0..40 {
			let link = path
				.ancestors()
				.find_map(|part| Some((part, self.symlinks.get(part)?)));
			let Some((part, target)) = link else {
				return self.files.get(&path);
			};
			path = target
				.join(path.strip_prefix(part).ok()?)
				.components()
				.filter(|part| *part != Component::CurDir)
				.collect();
		}
		None
	}

	/// Gets the contents of a directory.
	///
	/// ## Example
	///
	/// ```rust,no_run
	/// # use std::fs;
	/// use asar::AsarReader;
	/// use std::path::Path;
	///
	/// # let asar_file = fs::read("archive.asar")?;
	/// # let asar = AsarReader::new(&asar_file, None)?;
	/// let contents = asar.read_dir(Path::new("dir a/dir b")).unwrap();
	/// for file in contents {
	/// 	println!("file {}", file.display());
	/// }
	/// # Ok::<(), asar::Error>(())
	/// ```
	#[inline]
	pub fn read_dir(&self, path: &Path) -> Option<&[PathBuf]> {
		self.directories.get(path).map(|paths| paths.as_slice())
	}
}

/// This represents a file in an asar archive, with a byte slice referencing the
/// contents, and the integrity details containing file hashes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AsarFile<'a> {
	data: Cow<'a, [u8]>,
	executable: bool,
	missing: bool,
	integrity: Option<FileIntegrity>,
}

impl<'a> AsarFile<'a> {
	/// The data of the file.
	///
	/// ## Example
	/// ```rust,no_run
	/// # use std::fs;
	/// use asar::AsarReader;
	/// use std::path::Path;
	///
	/// # let asar_file = fs::read("archive.asar")?;
	/// # let asar = AsarReader::new(&asar_file, None)?;
	/// let file_info = asar.read(Path::new("hello.txt")).unwrap();
	/// assert_eq!(file_info.data(), b"Hello, World!");
	/// # Ok::<(), asar::Error>(())
	/// ```
	#[inline]
	pub fn data(&self) -> &[u8] {
		self.data.as_ref()
	}

	/// Whether this file is marked as executable.
	#[inline]
	pub const fn executable(&self) -> bool {
		self.executable
	}

	/// Whether this file is stored outside the archive and wasn't loaded,
	/// because the reader was created without an `asar_path`.
	///
	/// [`data`](Self::data) is empty when this is `true`.
	#[inline]
	pub const fn is_missing(&self) -> bool {
		self.missing
	}

	/// Integrity details of the file, such as hashes.
	///
	/// ## Example
	/// ```rust,no_run
	/// # use std::fs;
	/// use asar::AsarReader;
	/// use std::path::Path;
	///
	/// # let asar_file = fs::read("archive.asar")?;
	/// # let asar = AsarReader::new(&asar_file, None)?;
	/// let file_info = asar.read(Path::new("hello.txt")).unwrap();
	/// let integrity = file_info.integrity().unwrap();
	/// assert_eq!(
	/// 	integrity.hash(),
	/// 	b"\xf6\x95\x2d\x6e\xef\x55\x5d\xdd\x87\xac\xa6\x6e\x56\xb9\x15\x30\x22\
	/// x2d\x6e\x31\x84\x14\x81\x6f\x3b\xa7\xcf\x5b\xf6\x94\xbf\x0f"
	/// );
	/// # Ok::<(), asar::Error>(())
	/// ```
	#[inline]
	pub const fn integrity(&self) -> Option<&FileIntegrity> {
		self.integrity.as_ref()
	}
}

fn recursive_read<'a>(
	path: PathBuf,
	file_map: &mut BTreeMap<PathBuf, AsarFile<'a>>,
	dir_map: &mut BTreeMap<PathBuf, Vec<PathBuf>>,
	symlink_map: &mut BTreeMap<PathBuf, PathBuf>,
	header: &Header,
	begin_offset: usize,
	data: &'a [u8],
	asar_path: Option<&Path>,
) -> Result<()> {
	match header {
		Header::File(file) => {
			let missing = file.unpacked() && asar_path.is_none();
			let data = match (file.location(), asar_path) {
				(FileLocation::Offset { offset }, _) => {
					let bytes = begin_offset
						.checked_add(offset)
						.and_then(|start| Some(start..start.checked_add(file.size())?))
						.and_then(|range| data.get(range))
						.ok_or(Error::Truncated)?;
					Cow::Borrowed(bytes)
				}
				(FileLocation::Unpacked { .. }, Some(asar_path)) => read_unpacked(asar_path, &path)
					.map(Cow::Owned)
					.map_err(|err| Error::UnpackedIoError {
						path: path.clone(),
						err,
					})?,
				(FileLocation::Unpacked { .. }, None) => Cow::Borrowed(&[] as &[u8]),
			};
			#[cfg(feature = "check-integrity-on-read")]
			if let Some(integrity) = file.integrity().filter(|_| !missing) {
				check_integrity(&path, &data, integrity)?;
			}
			file_map.insert(path, AsarFile {
				data,
				executable: file.executable(),
				missing,
				integrity: file.integrity().cloned(),
			});
		}
		Header::Directory { files } => {
			let children = files
				.iter()
				.map(|(name, header)| {
					let child = path.join(name);
					let too_long = child.as_os_str().len() > MAX_PATH_LEN;
					if too_long || !is_plain_name(name) {
						return Err(invalid_path(&child));
					}
					Ok((child, header))
				})
				.collect::<Result<BTreeMap<_, _>>>()?;
			dir_map.insert(path, children.keys().cloned().collect());
			for (child, header) in children {
				recursive_read(
					child,
					file_map,
					dir_map,
					symlink_map,
					header,
					begin_offset,
					data,
					asar_path,
				)?;
			}
		}
		Header::Link { link } => {
			symlink_map.insert(path, link.clone());
		}
	}
	Ok(())
}

fn read_unpacked(asar_path: &Path, path: &Path) -> std::io::Result<Vec<u8>> {
	let mut root = asar_path.as_os_str().to_owned();
	root.push(".unpacked");
	let root = std::fs::canonicalize(root)?;
	let file = std::fs::canonicalize(root.join(path))?;
	// the name is safe by now, but a link inside the folder can still point
	// anywhere
	if !file.starts_with(&root) {
		return Err(std::io::Error::new(
			std::io::ErrorKind::InvalidData,
			"file is outside the .unpacked folder",
		));
	}
	std::fs::read(file)
}

#[cfg(feature = "check-integrity-on-read")]
fn check_integrity(path: &Path, data: &[u8], integrity: &FileIntegrity) -> Result<()> {
	let algorithm = integrity.algorithm();
	let mismatch = |block, expected: &[u8], actual| Error::HashMismatch {
		file: path.to_path_buf(),
		block,
		expected: expected.to_owned(),
		actual,
	};
	if integrity.block_size() > 0 {
		let blocks = data.chunks(integrity.block_size()).zip(integrity.blocks());
		for (idx, (block, expected)) in blocks.enumerate() {
			let hash = algorithm.hash(block);
			if hash != *expected {
				return Err(mismatch(Some(idx + 1), expected, hash));
			}
		}
	}
	let hash = algorithm.hash(data);
	if hash != integrity.hash() {
		return Err(mismatch(None, integrity.hash(), hash));
	}
	Ok(())
}

#[cfg(test)]
pub mod test {
	use super::AsarReader;
	use crate::{error::Error, header::TEST_ASAR};
	use include_dir::{include_dir, Dir};
	use std::path::Path;

	static ASAR_CONTENTS: Dir = include_dir!("$CARGO_MANIFEST_DIR/data/contents");

	#[test]
	fn test_reading() {
		let reader = AsarReader::new(TEST_ASAR, None).expect("failed to read asar");
		for (path, file) in reader.files() {
			let real_file = ASAR_CONTENTS
				.get_file(path)
				.unwrap_or_else(|| panic!("test.asar contains invalid file {}", path.display()));
			let real_contents = real_file.contents();
			let asar_contents = file.data();
			assert_eq!(real_contents, asar_contents);
		}
	}

	fn archive(json: &str, data: &[u8]) -> Vec<u8> {
		let padded = json.len().next_multiple_of(4);
		let sizes = [4, padded + 8, padded + 4, json.len()];
		let mut out = sizes.map(|size| (size as u32).to_le_bytes()).concat();
		out.extend_from_slice(json.as_bytes());
		out.resize(16 + padded, 0);
		out.extend_from_slice(data);
		out
	}

	#[test]
	fn names_that_leave_the_archive_are_refused() {
		for name in [
			"..",
			".",
			"",
			"/etc/passwd",
			"../up",
			"a/b",
			"a/",
			"a\\\\b",
			"a\\u0000b",
		] {
			let json = format!(r#"{{"files":{{"{name}":{{"size":1,"offset":"0"}}}}}}"#);
			let read = AsarReader::new(&archive(&json, b"x"), None).is_ok();
			assert!(!read, "{name:?} was accepted");
		}
	}

	#[test]
	fn impossible_sizes_are_an_error() {
		for (size, offset) in [(usize::MAX, 1), (1, usize::MAX), (3, 0), (1, 2)] {
			let json = format!(r#"{{"files":{{"a":{{"size":{size},"offset":"{offset}"}}}}}}"#);
			let data = archive(&json, b"hi");
			let result = AsarReader::new(&data, None);
			assert_eq!(
				result.unwrap_err(),
				Error::Truncated,
				"size {size}, offset {offset}"
			);
		}
		let mut huge_header = archive("", b"");
		huge_header[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
		assert_eq!(
			AsarReader::new(&huge_header, None).unwrap_err(),
			Error::Truncated
		);
	}

	// electron checks link, then files, then unpacked, and we have to agree
	// with what it runs
	#[test]
	fn ambiguous_entries_read_like_electron_reads_them() {
		let json = r#"{"files":{
			"dir":{"size":0,"offset":"0","files":{"evil.js":{"size":1,"offset":"0"}}},
			"link":{"size":0,"offset":"0","files":{},"link":"dir/evil.js"},
			"out":{"size":1,"offset":"0","unpacked":true}
		}}"#;
		let data = archive(json, b"x");
		let reader = AsarReader::new(&data, None).unwrap();
		assert!(reader.files().contains_key(Path::new("dir/evil.js")));
		assert!(reader.symlinks().contains_key(Path::new("link")));
		assert!(reader.files()[Path::new("out")].is_missing());
	}

	#[test]
	fn reading_follows_links_like_electron() {
		let json = r#"{"files":{
			"dir":{"files":{"f":{"size":1,"offset":"0"}}},
			"file":{"link":"./dir/f"},
			"chain":{"link":"file"},
			"folder":{"link":"dir"},
			"loop":{"link":"loop"}
		}}"#;
		let data = archive(json, b"x");
		let reader = AsarReader::new(&data, None).unwrap();
		for path in ["dir/f", "file", "chain", "folder/f"] {
			assert!(reader.read(Path::new(path)).is_some(), "{path} not found");
		}
		assert!(reader.read(Path::new("loop")).is_none());
	}

	#[cfg(feature = "check-integrity-on-read")]
	#[test]
	fn corrupt_contents_fail_the_hash_check() {
		let mut data = TEST_ASAR.to_vec();
		assert!(AsarReader::new(&data, None).is_ok());
		*data.last_mut().unwrap() ^= 1;
		let result = AsarReader::new(&data, None);
		assert!(matches!(result, Err(Error::HashMismatch { .. })));
	}
}
