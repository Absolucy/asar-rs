// SPDX-License-Identifier: Apache-2.0 OR MIT
use super::args::PackArgs;
use asar::AsarWriter;
use color_eyre::{
	eyre::{bail, WrapErr},
	Result,
};
use std::{
	fs::{self, File},
	io::BufWriter,
};
use walkdir::WalkDir;

pub fn pack(args: PackArgs) -> Result<()> {
	// these used to drop the matching files from the app without a word
	if args.unpack.is_some() || args.unpack_dir.is_some() || args.ordering.is_some() {
		bail!("--unpack, --unpack-dir and --ordering are not supported yet");
	}
	let mut asar = AsarWriter::new();
	let root = fs::canonicalize(&args.dir)
		.wrap_err_with(|| format!("failed to open {}", args.dir.display()))?;
	let entries = WalkDir::new(&root)
		.sort_by_file_name()
		.into_iter()
		.filter_entry(|entry| {
			let hidden = entry.file_name().to_string_lossy().starts_with('.');
			entry.depth() == 0 || !(args.exclude_hidden && hidden)
		});
	for entry in entries {
		let entry = entry.wrap_err("failed to get directory entry")?;
		let path = entry.path();
		let stripped_path = path.strip_prefix(&root)?;

		if entry.file_type().is_symlink() {
			let target = fs::canonicalize(path)
				.wrap_err_with(|| format!("failed to follow link {}", path.display()))?;
			let link = target.strip_prefix(&root).wrap_err_with(|| {
				format!(
					"{} links out of the package, to {}",
					path.display(),
					target.display()
				)
			})?;
			asar.write_symlink(stripped_path, link)
				.wrap_err_with(|| format!("failed to write {} to asar", path.display()))?;
			continue;
		}
		if !entry.file_type().is_file() {
			continue;
		}

		let file = fs::read(path).wrap_err_with(|| format!("failed to read {}", path.display()))?;

		asar.write_file(stripped_path, &file, is_executable::is_executable(path))
			.wrap_err_with(|| format!("failed to write {} to asar", path.display()))?;
	}

	let mut out = BufWriter::new(
		File::create(&args.output)
			.wrap_err_with(|| format!("failed to create {}", args.output.display()))?,
	);
	asar.finalize(&mut out)
		.wrap_err_with(|| format!("failed to write asar to {}", args.output.display()))?;
	out.into_inner()
		.wrap_err("failed to de-buf writer")?
		.sync_all()
		.wrap_err_with(|| format!("failed to sync {} to disk", args.output.display()))?;

	Ok(())
}
