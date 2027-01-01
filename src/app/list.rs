// SPDX-License-Identifier: Apache-2.0 OR MIT
use super::args::ListArgs;
use asar::AsarReader;
use color_eyre::{eyre::WrapErr, Result};
use std::path::{Path, MAIN_SEPARATOR};

pub fn list(args: ListArgs) -> Result<()> {
	let file = std::fs::read(&args.archive)
		.wrap_err_with(|| format!("failed to read archive {}", args.archive.display()))?;
	let reader = AsarReader::new(&file, None).wrap_err("failed to read archive")?;
	for path in reader.files().keys() {
		println!("{}", printable(path));
	}
	for (path, link) in reader.symlinks() {
		println!("{} -> {}", printable(path), printable(link));
	}

	Ok(())
}

/// Names can hold terminal control codes, which could fake or hide whole lines.
fn printable(path: &Path) -> String {
	let mut out = MAIN_SEPARATOR.to_string();
	for c in path.to_string_lossy().chars() {
		if c.is_control() {
			out.extend(c.escape_default());
		} else {
			out.push(c);
		}
	}
	out
}
