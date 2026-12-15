// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use crate::evals::find_similar;
use crate::shell::*;
use crate::strings::replace_escaped_character;
use itertools::Itertools;

pub fn get_path_files() -> Vec<String> {
	let env = std::env::var("_PR_EXECUTABLES");
	if let Ok(env) = env
		&& !env.is_empty()
	{
		return env.split(' ').map(|s| s.to_owned()).collect();
	}

	let path_env = path_env();

	crate::dlog!(6, "path_env: {}", path_env);

	let path_env_sep = path_env_sep();

	let path = path_env.split(path_env_sep).collect::<Vec<&str>>();
	let mut all_executable = vec![];
	for p in path {
		#[cfg(windows)]
		let p = path_convert(p);

		crate::dlog!(7, "p={}", p);

		let files = match std::fs::read_dir(p) {
			Ok(files) => files,
			Err(_) => continue,
		};
		for file in files {
			let file = file.unwrap();
			#[allow(unused_mut)]
			let mut file_name = file.file_name().into_string().unwrap();

			#[cfg(windows)]
			{
				if file_name.ends_with(".dll") {
					continue;
				}
				strip_extension(&mut file_name);
			}

			all_executable.push(file_name);
		}
	}

	crate::dlog!(7, "all_executable={:?}", all_executable);

	all_executable
		.iter()
		.unique()
		.cloned()
		.collect::<Vec<String>>()
		.into_iter()
		.map(|s| shell_path_post_processing(&s))
		.collect()
}

pub fn best_match_file(input: &str) -> Option<String> {
	let quoted = input.starts_with('\'') || input.starts_with('"') || input.starts_with('`');
	let mut input = if quoted {
		input
			.trim_matches(|c| c == '\'' || c == '"' || c == '`')
			.to_owned()
	} else {
		replace_escaped_character(input, ' ', " ")
	};
	crate::dlog!(5, "best_match_file input: {}", input);
	let mut exit_dirs = Vec::new();
	let mut files = loop {
		match std::fs::read_dir(&input) {
			Ok(files) => break files,
			Err(_) => {
				if let Some((dirs, exit_dir)) = input.rsplit_once(std::path::MAIN_SEPARATOR) {
					exit_dirs.push(exit_dir.to_owned());
					input = dirs.to_owned();
				} else {
					exit_dirs.push(input.to_owned());
					input = ".".to_owned();
					break std::fs::read_dir("./").unwrap();
				}
			}
		}
	};

	while let Some(exit_dir) = exit_dirs.pop() {
		let dir_files = files
			.map(|file| file.unwrap().file_name().into_string().unwrap())
			.collect::<Vec<String>>();

		crate::dlog!(6, "dir_files: {:?}", dir_files);

		let best_match = find_similar(&exit_dir, &dir_files);
		best_match.as_ref()?;

		input = format!("{}/{}", input, best_match.unwrap());
		files = match std::fs::read_dir(&input) {
			Ok(files) => files,
			Err(_) => break,
		};
	}

	crate::dlog!(5, "best_match_file final input: {}", input);
	crate::dlog!(6, "shell type is: {:?}", get_shell_type());
	let input = shell_path_post_processing(&input);
	crate::dlog!(
		5,
		"best_match_file final input after shell postprocessing: {}",
		input
	);
	Some(input)
}

pub fn config_files() -> Vec<String> {
	let mut paths = system_config_path();
	paths.push(user_config_path());

	let mut files = Vec::new();
	for path in paths {
		if std::path::Path::new(&path).exists() {
			files.push(path);
		}
	}
	files
}

fn system_config_path() -> Vec<String> {
	#[cfg(windows)]
	let xdg_config_dirs = std::env::var("PROGRAMDATA")
		.unwrap_or_else(|_| "C:\\ProgramData".to_string())
		.split(';')
		.map(|s| format!("{}/pay-respects/config.toml", s))
		.collect::<Vec<String>>();
	#[cfg(not(windows))]
	let xdg_config_dirs = std::env::var("XDG_CONFIG_DIRS")
		.unwrap_or_else(|_| "/etc/xdg".to_string())
		.split(':')
		.map(|s| format!("{}/pay-respects/config.toml", s))
		.collect::<Vec<String>>();

	xdg_config_dirs
}

pub fn user_config_path() -> String {
	#[cfg(windows)]
	let xdg_config_home = std::env::var("APPDATA").unwrap();
	#[cfg(not(windows))]
	let xdg_config_home = std::env::var("XDG_CONFIG_HOME")
		.unwrap_or_else(|_| std::env::var("HOME").unwrap() + "/.config");

	format!("{}/pay-respects/config.toml", xdg_config_home)
}

#[cfg(windows)]
fn msys2_conv_path(p: &str) -> std::io::Result<String> {
	let output = std::process::Command::new("cygpath")
		.arg("-w")
		.arg(p)
		.output()?;
	if !output.status.success() {
		return Err(std::io::Error::other("cygpath failed"));
	}
	let converted = String::from_utf8_lossy(&output.stdout).trim().to_owned();
	if converted.is_empty() {
		return Err(std::io::Error::new(
			std::io::ErrorKind::InvalidData,
			"cygpath returned an empty path",
		));
	}
	Ok(converted)
}
#[cfg(windows)]
fn is_msystem() -> bool {
	std::env::var_os("MSYSTEM").is_some_and(|value| !value.is_empty())
}

#[cfg_attr(not(windows), allow(dead_code))]
fn is_windows_style_path(path: &str) -> bool {
	let bytes = path.as_bytes();
	(bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
		|| path.starts_with(r"\\")
}

#[cfg(windows)]
fn path_env() -> String {
	// Git Bash passes PATH to native Windows processes in Windows form
	// (`;`-separated), so read it directly instead of asking `bash`, which
	// may resolve to WSL's bash.exe.
	std::env::var("PATH").unwrap_or_default()
}

#[cfg(windows)]
pub fn path_env_sep() -> &'static str {
	";"
}

#[cfg(windows)]
pub fn path_convert(path: &str) -> String {
	if !is_msystem() || is_windows_style_path(path) {
		return path.to_owned();
	}
	msys2_conv_path(path).unwrap_or_else(|_| path.to_owned())
}

#[cfg(windows)]
fn resolve_shell_path(shell: &str) -> String {
	if !is_msystem() || shell.contains('/') || shell.contains('\\') {
		return shell.to_owned();
	}

	let requested = shell.trim_end_matches(".exe").to_ascii_lowercase();
	if let Some(exepath) = std::env::var_os("EXEPATH") {
		let base = path_convert(&exepath.to_string_lossy());
		let candidate = std::path::Path::new(&base).join(format!("{}.exe", requested));
		if candidate.is_file() {
			return candidate.to_string_lossy().into_owned();
		}
	}

	for variable in ["SHELL", "BASH"] {
		let Ok(candidate) = std::env::var(variable) else {
			continue;
		};
		let matches_shell = std::path::Path::new(&candidate)
			.file_name()
			.and_then(|name| name.to_str())
			.is_some_and(|name| {
				name.trim_end_matches(".exe")
					.eq_ignore_ascii_case(&requested)
			});
		if !matches_shell {
			continue;
		}
		let converted = path_convert(&candidate);
		if std::path::Path::new(&converted).is_file() {
			return converted;
		}
		if !converted.to_ascii_lowercase().ends_with(".exe") {
			let with_extension = format!("{}.exe", converted);
			if std::path::Path::new(&with_extension).is_file() {
				return with_extension;
			}
		}
	}

	shell.to_owned()
}

#[cfg(not(windows))]
fn resolve_shell_path(shell: &str) -> String {
	shell.to_owned()
}

/// Build a shell command, resolving bare shell names to Git Bash when running
/// under MSYSTEM on Windows instead of letting Windows pick System32's bash.
pub fn shell_command(shell: &str) -> std::process::Command {
	std::process::Command::new(resolve_shell_path(shell))
}

#[cfg(windows)]
fn strip_extension(file_name: &mut String) {
	let suffixies = [".exe", ".sh", ".ps1"];
	for suffix in suffixies {
		if let Some(file_name_strip) = file_name.strip_suffix(suffix) {
			*file_name = file_name_strip.to_owned();
			break;
		}
	}
}

#[cfg(not(windows))]
fn path_env() -> String {
	std::env::var("PATH").unwrap()
}

#[cfg(not(windows))]
pub fn path_env_sep() -> &'static str {
	":"
}

#[cfg(test)]
mod tests {
	use super::is_windows_style_path;
	#[cfg(not(windows))]
	use super::{path_env_sep, resolve_shell_path};

	#[test]
	fn detects_windows_style_paths() {
		assert!(is_windows_style_path("C:\\Users\\name"));
		assert!(is_windows_style_path("c:/Users/name"));
		assert!(is_windows_style_path(r"\\server\share"));
		assert!(!is_windows_style_path("/usr/bin/bash"));
		assert!(!is_windows_style_path("bash"));
	}

	#[cfg(not(windows))]
	#[test]
	fn uses_platform_path_separator() {
		assert_eq!(path_env_sep(), ":");
	}

	#[cfg(not(windows))]
	#[test]
	fn keeps_shell_name_outside_windows_msystem() {
		assert_eq!(resolve_shell_path("bash"), "bash");
	}
}
