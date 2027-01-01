// SPDX-License-Identifier: Apache-2.0 OR MIT
use super::args::ExtractArgs;
use asar::AsarReader;
use color_eyre::{
	eyre::{bail, eyre, WrapErr},
	Result,
};
#[cfg(unix)]
use std::os::unix::fs::symlink;
#[cfg(windows)]
use std::os::windows::fs::symlink_file as symlink;
use std::{
	fs,
	io::{self, ErrorKind},
	path::{Component, Path, PathBuf},
};

pub fn extract(args: ExtractArgs, read_unpacked: bool) -> Result<()> {
	let file = fs::read(&args.archive)
		.wrap_err_with(|| format!("failed to open archive {}", args.archive.display()))?;
	let asar_path = read_unpacked.then_some(args.archive);
	let reader = AsarReader::new(&file, asar_path).wrap_err("failed to read archive")?;
	// check every link before writing anything, so a bad archive leaves nothing
	// behind
	let links = reader
		.symlinks()
		.iter()
		.map(|(path, link)| {
			let target = link_target(path, link)
				.ok_or_else(|| eyre!("{path:?} links out of the archive, to {link:?}"))?;
			Ok((path, target))
		})
		.collect::<Result<Vec<_>>>()?;

	for path in reader.directories().keys() {
		let out_path = args.destination.join(path);
		// left by an earlier extraction, and writing through it could leave the
		// destination
		if !path.as_os_str().is_empty() && out_path.is_symlink() {
			bail!(
				"{} is a link, refusing to extract into it",
				out_path.display()
			);
		}
		fs::create_dir_all(&out_path)
			.wrap_err_with(|| format!("failed to write directory {}", out_path.display()))?;
	}
	let (missing, files) = reader
		.files()
		.iter()
		.partition::<Vec<_>, _>(|(_, file)| file.is_missing());
	for (path, file) in files {
		let out_path = args.destination.join(path);
		remove_old(&out_path)
			.and_then(|()| fs::write(&out_path, file.data()))
			.wrap_err_with(|| format!("failed to write file {}", out_path.display()))?;
		#[cfg(unix)]
		if file.executable() {
			use std::os::unix::fs::PermissionsExt;
			fs::set_permissions(&out_path, fs::Permissions::from_mode(0o755))
				.wrap_err_with(|| format!("failed to make {} executable", out_path.display()))?;
		}
	}
	for (path, target) in links {
		let out_path = args.destination.join(path);
		remove_old(&out_path)
			.and_then(|()| symlink(target, &out_path))
			.wrap_err_with(|| format!("failed to write symbolic link {}", out_path.display()))?;
	}

	if let Some((path, _)) = missing.first() {
		bail!(
			"extracted everything except {} files in the .unpacked folder, such as {path:?}. Pass \
			 --read-unpacked to include them",
			missing.len()
		);
	}
	Ok(())
}

/// Archives store links relative to their root, but the OS resolves a link from
/// the folder it's in. Returns `None` if the link leaves the archive.
fn link_target(path: &Path, link: &Path) -> Option<PathBuf> {
	let up = path.parent()?.components().map(|_| Component::ParentDir);
	let down = link
		.components()
		.filter(|part| *part != Component::CurDir)
		.map(|part| matches!(part, Component::Normal(_)).then_some(part))
		.collect::<Option<Vec<_>>>()?;
	Some(up.chain(down).collect())
}

/// Writing to an existing link would write to whatever it points at.
fn remove_old(path: &Path) -> io::Result<()> {
	match fs::remove_file(path) {
		Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
		result => result,
	}
}

#[cfg(test)]
mod test {
	use super::link_target;
	use std::path::{Path, PathBuf};

	#[test]
	fn links_stay_inside_the_destination() {
		let target = |path, link| link_target(Path::new(path), Path::new(link));
		assert_eq!(target("link", "./c"), Some(PathBuf::from("c")));
		assert_eq!(
			target("a/b/link", "c/file"),
			Some(PathBuf::from("../../c/file"))
		);
		for outside in ["../x", "/etc/passwd", "a/../../x"] {
			assert_eq!(target("a/link", outside), None, "{outside} was allowed");
		}
	}
}
