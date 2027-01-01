// SPDX-License-Identifier: Apache-2.0 OR MIT
use crate::{
	error::{invalid_path, Error, Result},
	header::{is_plain_name, File, FileIntegrity, FileLocation, HashAlgorithm, Header},
	reader::AsarReader,
};
use byteorder::{LittleEndian, WriteBytesExt};
use std::{
	collections::{BTreeMap, VecDeque},
	io::{ErrorKind, Write},
	path::{Component, Path, PathBuf},
};

const BLOCK_SIZE: usize = 4 * 1024 * 1024; // 4 MiB

pub struct AsarWriter {
	files: BTreeMap<PathBuf, File>,
	symlinks: BTreeMap<PathBuf, PathBuf>,
	buffer: Vec<u8>,
	offset: usize,
	hasher: HashAlgorithm,
}

impl AsarWriter {
	/// Creates a new [`AsarWriter`], with an empty buffer and the default
	/// [`HashAlgorithm`]
	pub const fn new() -> Self {
		Self {
			files: BTreeMap::new(),
			symlinks: BTreeMap::new(),
			offset: 0,
			buffer: Vec::new(),
			hasher: HashAlgorithm::Sha256,
		}
	}

	/// Creates a new [`AsarWriter`], with an empty buffer and the given
	/// [`HashAlgorithm`]
	///
	/// Currently useless, as only one [`HashAlgorithm`] —
	/// [`HashAlgorithm::Sha256`] — is supported
	pub const fn new_with_algorithm(hasher: HashAlgorithm) -> Self {
		Self {
			files: BTreeMap::new(),
			symlinks: BTreeMap::new(),
			buffer: Vec::new(),
			offset: 0,
			hasher,
		}
	}

	/// Adds all the files from an [`AsarReader`] to the [`AsarWriter`].
	///
	/// ## Example
	/// ```rust,no_run
	/// # use std::fs;
	/// use asar::{AsarReader, AsarWriter, Header};
	///
	/// # let asar_file = fs::read("archive.asar")?;
	/// let reader = AsarReader::new(&asar_file, None)?;
	/// let mut writer = AsarWriter::new();
	/// writer.add_from_reader(&reader)?;
	///
	/// # Ok::<(), asar::Error>(())
	/// ```
	///
	/// ## Errors
	///
	///  - If the archive has unpacked files and the reader was created without
	///    an `asar_path`, because their contents aren't available.
	pub fn add_from_reader(&mut self, reader: &AsarReader) -> Result<()> {
		for (path, file) in reader.files() {
			if file.is_missing() {
				return Err(Error::UnpackedIoError {
					path: path.clone(),
					err: ErrorKind::NotFound.into(),
				});
			}
			self.write_file(path, file.data(), file.executable())?;
		}
		for (path, link) in reader.symlinks() {
			self.write_symlink(path, link)?;
		}
		Ok(())
	}

	/// Write a file to the archive.
	/// This appends the contents to the buffer, adds the file to the header,
	/// and updates the offset.
	///
	/// ## Errors
	///
	///  - If the file already exists in the archive, or would sit where there
	///    already is a folder, returns an [`Error::FileAlreadyWritten`]
	///  - If the path has `..` in it, is empty, or isn't UTF-8
	///
	/// ## Example
	///
	/// ```rust,no_run
	/// use asar::AsarWriter;
	///
	/// let mut writer = AsarWriter::new();
	/// writer.write_file("bad news.txt", b"Nothing travels faster than the speed of light with the possible exception of bad news, which obeys its own special laws.", false)?;
	/// # Ok::<(), asar::Error>(())
	/// ```
	pub fn write_file(
		&mut self,
		path: impl AsRef<Path>,
		bytes: impl AsRef<[u8]>,
		executable: bool,
	) -> Result<()> {
		self.write_file_impl(path.as_ref(), bytes.as_ref(), executable)
	}

	/// Write a symbolic link to the archive.
	///
	/// `link` is relative to the root of the archive, not to the folder the
	/// link is in.
	pub fn write_symlink(&mut self, path: impl AsRef<Path>, link: impl AsRef<Path>) -> Result<()> {
		let path = self.free_path(path.as_ref())?;
		self.symlinks.insert(path, link.as_ref().to_path_buf());
		Ok(())
	}

	/// Turns a path into the form it has in the header, and makes sure nothing
	/// is there yet.
	fn free_path(&self, path: &Path) -> Result<PathBuf> {
		let clean = path
			.components()
			.filter(|part| matches!(part, Component::Normal(_) | Component::ParentDir))
			.map(|part| part.as_os_str().to_str().filter(|name| is_plain_name(name)))
			.collect::<Option<PathBuf>>()
			.filter(|path| !path.as_os_str().is_empty())
			.ok_or_else(|| invalid_path(path))?;
		let below = |next: Option<&PathBuf>| next.is_some_and(|next| next.starts_with(&clean));
		// a file can't also be a folder, in either direction
		let taken = clean
			.ancestors()
			.any(|part| self.files.contains_key(part) || self.symlinks.contains_key(part))
			|| below(self.files.range(clean.clone()..).next().map(|(k, _)| k))
			|| below(self.symlinks.range(clean.clone()..).next().map(|(k, _)| k));
		if taken {
			return Err(Error::FileAlreadyWritten(path.to_path_buf()));
		}
		Ok(clean)
	}

	fn write_file_impl(&mut self, path: &Path, bytes: &[u8], executable: bool) -> Result<()> {
		let path = self.free_path(path)?;
		let file = File::new(
			FileLocation::Offset {
				offset: self.offset,
			},
			bytes.len(),
			executable,
			Some(FileIntegrity::new(
				self.hasher,
				self.hasher.hash(bytes),
				BLOCK_SIZE,
				self.hasher.hash_blocks(BLOCK_SIZE, bytes),
			)),
		);
		self.buffer.extend_from_slice(bytes);
		self.offset += bytes.len();
		self.files.insert(path, file);
		Ok(())
	}

	/// Finalizes the archive, writing the [`Header`] and the files to the
	/// writer.
	///
	/// The buffer is also flushed before returning.
	///
	/// Returns the amount of bytes written.
	///
	/// ## Errors
	///
	///  - If writing fails, an [std::io::Error] is returned.
	///
	/// ## Example
	///
	/// ```rust,no_run
	/// use asar::AsarWriter;
	/// use std::fs::File;
	///
	/// let mut writer = AsarWriter::new();
	/// writer.write_file("bad news.txt", b"Nothing travels faster than the speed of light with the possible exception of bad news, which obeys its own special laws.", false)?;
	/// writer.write_file("advice.txt", b"Don't Panic.", false)?;
	/// writer.write_file("truth.txt", b"In the beginning the Universe was created. This has made a lot of people very angry and been widely regarded as a bad move.", false)?;
	/// let mut file = File::create("archive.asar")?;
	/// writer.finalize(&mut file)?;
	/// # Ok::<(), asar::Error>(())
	/// ```
	pub fn finalize<FinalWriter>(self, mut final_writer: FinalWriter) -> Result<usize>
	where
		FinalWriter: Write,
	{
		let mut header = Header::new();
		for (path, file) in self.files {
			let path = path_to_reverse_components(&path)?;
			recursive_add_to_header(path, Header::File(file), &mut header);
		}
		for (path, link) in self.symlinks {
			let path = path_to_reverse_components(&path)?;
			recursive_add_to_header(path, Header::Link { link }, &mut header);
		}
		let mut written = 0;
		let mut json = serde_json::to_string(&header)?.into_bytes();

		let json_size = json.len() as u32;
		let aligned_json_size = json_size + (4 - (json_size % 4)) % 4;
		json.resize(aligned_json_size as usize, 0);

		final_writer.write_u32::<LittleEndian>(4)?;
		written += std::mem::size_of::<u32>();
		final_writer.write_u32::<LittleEndian>(aligned_json_size + 8)?;
		written += std::mem::size_of::<u32>();
		final_writer.write_u32::<LittleEndian>(aligned_json_size + 4)?;
		written += std::mem::size_of::<u32>();
		final_writer.write_u32::<LittleEndian>(json_size)?;
		written += std::mem::size_of::<u32>();
		final_writer.write_all(&json)?;
		written += json.len();
		final_writer.write_all(&self.buffer)?;
		written += self.buffer.len();
		final_writer.flush()?;
		Ok(written)
	}
}

impl Default for AsarWriter {
	/// Creates a new [`AsarWriter`], with an empty buffer and the default
	/// [`HashAlgorithm`]
	fn default() -> Self {
		Self::new()
	}
}

fn path_to_reverse_components(path: &Path) -> Result<VecDeque<String>> {
	Ok(path
		.components()
		.filter_map(|c| match c {
			Component::Prefix(_) | Component::RootDir => None,
			Component::ParentDir | Component::CurDir => unreachable!("path not absolutized"),
			Component::Normal(path) => Some(
				path.to_str()
					.map(str::to_string)
					.unwrap_or_else(|| path.to_string_lossy().into_owned()),
			),
		})
		.collect())
}

fn recursive_add_to_header(
	mut path: VecDeque<String>,
	file_or_symlink: Header,
	header: &mut Header,
) {
	let header_map = match header {
		Header::Directory { files } => files,
		_ => return,
	};
	match path.pop_front() {
		Some(name) if path.is_empty() => {
			header_map.insert(name, file_or_symlink);
		}
		Some(name) => {
			let new_header = header_map.entry(name).or_insert_with(Header::new);
			recursive_add_to_header(path, file_or_symlink, new_header);
		}
		None => {
			unreachable!("path must have at least one component");
		}
	};
}

#[cfg(test)]
mod test {
	use super::AsarWriter;
	use crate::{
		error::Error,
		header::{Header, TEST_ASAR},
		reader::AsarReader,
	};
	use std::{io::Cursor, path::Path};

	#[test]
	fn bad_paths_are_an_error_instead_of_a_panic() {
		for path in ["", "/", "..", "a/../b", "a\\b"] {
			let result = AsarWriter::new().write_file(path, b"x", false);
			assert!(
				matches!(result, Err(Error::Io(_))),
				"{path:?} gave {result:?}"
			);
		}
	}

	#[test]
	fn nothing_gets_silently_replaced() {
		let taken = |second: &dyn Fn(&mut AsarWriter) -> crate::Result<()>| {
			let mut writer = AsarWriter::new();
			writer.write_file("dir/file", b"1", false).unwrap();
			writer.write_symlink("link", "dir/file").unwrap();
			matches!(second(&mut writer), Err(Error::FileAlreadyWritten(_)))
		};
		assert!(taken(&|w| w.write_file("/dir/file", b"2", false)));
		assert!(taken(&|w| w.write_file("./dir/file", b"2", false)));
		assert!(taken(&|w| w.write_file("dir", b"2", false)));
		assert!(taken(&|w| w.write_file("dir/file/below", b"2", false)));
		assert!(taken(&|w| w.write_file("link/below", b"2", false)));
		assert!(taken(&|w| w.write_symlink("dir", "link")));
		assert!(taken(&|w| w.write_symlink("link", "dir")));
		assert!(!taken(&|w| w.write_file("dir/other", b"2", false)));
		assert!(!taken(&|w| w.write_file("dir2", b"2", false)));
	}

	#[test]
	fn repacking_keeps_links_and_executables() {
		let mut first = Vec::new();
		let mut writer = AsarWriter::new();
		writer.write_file("run.sh", b"#!/bin/sh", true).unwrap();
		writer.write_symlink("alias", "run.sh").unwrap();
		writer.finalize(&mut first).unwrap();

		let reader = AsarReader::new(&first, None).unwrap();
		let mut second = Vec::new();
		let mut writer = AsarWriter::new();
		writer.add_from_reader(&reader).unwrap();
		writer.finalize(&mut second).unwrap();

		assert!(AsarReader::new(&second, None).unwrap().files()[Path::new("run.sh")].executable());
		assert_eq!(first, second);
	}

	#[test]
	pub fn round_trip() {
		let (header_a, offset_a) =
			Header::read(&mut &*TEST_ASAR).expect("failed to read asar header");
		let reader_a = AsarReader::new_from_header(header_a, offset_a, TEST_ASAR, None)
			.expect("failed to read asar");
		let mut writer = AsarWriter::new();
		writer
			.add_from_reader(&reader_a)
			.expect("failed to add asar");
		let mut out = Cursor::new(Vec::<u8>::new());
		writer.finalize(&mut out).expect("failed to finalize asar");
		let out = out.into_inner();
		let out_ref = out.as_ref() as &[u8];
		let (header_b, offset_b) =
			Header::read(&mut &*out_ref).expect("failed to read asar header");
		let reader_b = AsarReader::new_from_header(header_b, offset_b, &out, None)
			.expect("failed to read new asar");
		let files_a = reader_a.files();
		let files_b = reader_b.files();
		let mut missing = Vec::new();
		let mut differs = Vec::new();
		assert_eq!(files_a.len(), files_b.len());
		for (k, v) in files_a {
			match files_b.get(k) {
				Some(v2) => {
					if v != v2 {
						differs.push((k.to_owned(), v.data(), v2.data()));
					}
				}
				None => {
					missing.push(k.to_owned());
				}
			}
		}
		if !missing.is_empty() || !differs.is_empty() {
			for m in missing {
				println!("missing: {}", m.display());
			}
			for (path, correct, incorrect) in differs {
				println!("differs: {}", path.display());
				let correct = std::str::from_utf8(correct).unwrap();
				let incorrect = std::str::from_utf8(incorrect).unwrap();
				println!("correct: {}", correct);
				println!("incorrect: {}", incorrect);
				println!();
			}
			panic!("ASAR archives differ!");
		}
	}
}
