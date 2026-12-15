use std::io::stderr;
use std::process::{Stdio, exit};
use std::thread;
use std::time::{Duration, Instant};

use colored::Colorize;
use pay_respects_select::{Choice, select};
use pay_respects_utils::files::shell_command;
use pay_respects_utils::strings::{format_prefix, print_error, remove_color_codes};

use crate::config;
use crate::data::Data;
use crate::highlighting::highlight_difference;
use crate::integrations::get_error_from_multiplexer;
use crate::rules::match_rule;
use crate::shell::{
	add_candidates_no_dup, add_privilege, history_command, module_output, shell_evaluated_commands,
	shell_syntax,
};

pub fn suggest_candidates(data: &mut Data) {
	if data.split.is_empty() {
		return;
	}
	let shell = &data.shell_type;
	let command = &data.command;
	let mut final_candidates = vec![];

	let fallbacks = &data.fallbacks;

	if let Some(candidates) = get_standard_suggestions(data) {
		add_candidates_no_dup(command, &mut final_candidates, &candidates);
		data.candidates = final_candidates
			.iter()
			.map(|s| shell_syntax(shell, s))
			.collect();
	}

	if !final_candidates.is_empty() {
		return;
	}

	for fallback in fallbacks {
		let candidates = module_output(data, fallback);
		if let Some(candidates) = candidates {
			add_candidates_no_dup(command, &mut final_candidates, &candidates);
			data.candidates = final_candidates
				.iter()
				.map(|s| shell_syntax(shell, s))
				.collect();
			return;
		}
	}
}

fn get_standard_suggestions(data: &Data) -> Option<Vec<String>> {
	let command = &data.command;
	// likely comment only
	if command.is_empty() {
		return None;
	}
	let target_rule = data.get_target_rule();
	let privilege = &data.privilege;

	let mut suggest_candidates = vec![];
	let mut module_candidates = vec![];
	let mut final_candidates = vec![];

	let modules = &data.modules;

	thread::scope(|s| {
		s.spawn(|| {
			for module in modules {
				let new_candidates = module_output(data, module);

				if let Some(candidates) = new_candidates {
					add_candidates_no_dup(command, &mut module_candidates, &candidates);
				}
			}
		});

		if let Some(candidates) = match_rule(target_rule, data) {
			add_candidates_no_dup(command, &mut suggest_candidates, &candidates);
		}
		if let Some(candidates) = match_rule("_PR_general", data) {
			add_candidates_no_dup(command, &mut suggest_candidates, &candidates);
		}
		if privilege.is_none()
			&& let Some(candidates) = match_rule("_PR_privilege", data)
		{
			add_candidates_no_dup(command, &mut suggest_candidates, &candidates);
		}
	});

	add_candidates_no_dup(command, &mut final_candidates, &module_candidates);
	add_candidates_no_dup(command, &mut final_candidates, &suggest_candidates);

	if !final_candidates.is_empty() {
		return Some(final_candidates);
	}

	if std::env::var("_PR_NO_DESPERATE").is_err()
		&& let Some(candidates) = match_rule("_PR_fallback", data)
	{
		add_candidates_no_dup(command, &mut final_candidates, &candidates);
		return Some(final_candidates);
	}
	None
}

/// What to do with the selected suggestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Acceptance {
	/// Run it.
	Run,
	/// Put it back into the prompt for the user to edit.
	Prompt,
	/// Editing was cancelled.
	Cancelled,
}

pub fn select_candidate(data: &mut Data) -> Acceptance {
	let candidates = &data.candidates;
	pay_respects_utils::dlog!(2, "candidates: {:?}", candidates);

	let active_candidates = candidates
		.iter()
		.map(|candidate| highlight_difference(data, candidate, true).unwrap())
		.collect::<Vec<String>>();

	let inactive_candidates = candidates
		.iter()
		.map(|candidate| highlight_difference(data, candidate, false).unwrap())
		.collect::<Vec<String>>();

	let colors = data.config.ui.colors;

	let msg = format!("{}", t!("multi-suggest", num = candidates.len()))
		.color(colors.accent)
		.bold()
		.to_string();
	let confirm = format!("[{}]", t!("confirm-yes"))
		.color(colors.correct)
		.to_string();
	let hint = format!(
		"{} {} {} {} {}",
		"[↑/↓/j/k]".color(colors.accent),
		confirm,
		"[ESC]".color(colors.wrong),
		"[e]".color(colors.accent),
		t!("edit").color(colors.accent)
	);

	let choice = select(
		&data.config.ui,
		&msg,
		&hint,
		&active_candidates,
		&inactive_candidates,
		true,
	)
	.unwrap_or_else(|err| {
		print_error(&format!("Selection failed: {}", err));
		exit(1);
	});

	let (selection, edit) = match choice {
		Choice::Picked(index) => (index, false),
		Choice::Edit(index) => (index, true),
	};

	let mut suggestion = candidates[selection].to_string();

	if edit {
		let use_prompt =
			data.config.ui.prompt_edit && crate::shell::prompt_insert_supported(&data.shell_type);

		if use_prompt {
			data.update_suggest(&suggestion);
			data.expand_suggest();
			let command = history_command(
				&data.shell,
				data.privilege.as_deref(),
				data.suggest.as_deref().unwrap_or_default(),
			);
			crate::shell::print_prompt_command(&data.shell_type, &command);
			data.candidates.clear();
			return Acceptance::Prompt;
		}

		let command = history_command(&data.shell, data.privilege.as_deref(), &suggestion);
		let Some(edited) = crate::editor::edit(&command) else {
			data.candidates.clear();
			return Acceptance::Cancelled;
		};
		// the editor returns the command as it should be run, keep it verbatim
		data.privilege = None;
		suggestion = edited;
	}

	data.update_suggest(&suggestion);
	data.expand_suggest();

	let highlighted =
		highlight_difference(data, &suggestion, true).unwrap_or_else(|| suggestion.clone());
	let output = if let Some(prefix) = &data.prompt_prefix {
		let output = format_prefix(prefix, &highlighted, colors.accent);
		data.input_command = remove_color_codes(&output)
			.trim_start_matches(prefix)
			.to_string();
		output
	} else {
		highlighted
	};
	eprintln!("{}", output);

	data.candidates.clear();
	Acceptance::Run
}

pub fn execute_suggestion(data: &Data) -> Result<(), String> {
	let shell = &data.shell_type;
	let command = &data.suggest.clone().unwrap();
	let history_command = history_command(&data.shell, data.privilege.as_deref(), command);
	pay_respects_utils::dlog!(2, "running command: {}", command);

	let eval_method = &data.config.eval_method;
	if eval_method == &config::EvalMethod::Shell {
		shell_execution(data, command);
		return Ok(());
	};

	let now = Instant::now();
	let process = run_suggestion(data, command);

	if process.success() {
		shell_evaluated_commands(shell, &history_command, true);
		Ok(())
	} else {
		shell_evaluated_commands(shell, &history_command, false);
		if now.elapsed() > Duration::from_secs(3) {
			exit(1);
		}
		get_suggestion_error(data, command)
	}
}

pub fn inline_suggestion(data: &mut Data) {
	if data.split.is_empty() {
		return;
	}

	if let Some(candidates) = get_standard_suggestions(data) {
		data.candidates = candidates
			.iter()
			.map(|s| shell_syntax(&data.shell_type, s))
			.collect();
	}
}

pub fn run_suggestion(data: &Data, command: &str) -> std::process::ExitStatus {
	let shell = &data.shell;
	let privilege = &data.privilege;
	let command = if let Some(env) = &data.env {
		format!("{env} {command}")
	} else {
		command.to_string()
	};

	match privilege {
		Some(sudo) => std::process::Command::new(sudo)
			.arg(shell)
			.arg("-c")
			.arg(command)
			.stdout(stderr())
			.stderr(Stdio::inherit())
			.status()
			.expect("failed to execute process"),
		None => shell_command(shell)
			.arg("-c")
			.arg(command)
			.stdout(stderr())
			.stderr(Stdio::inherit())
			.status()
			.expect("failed to execute process"),
	}
}

pub fn shell_execution(data: &Data, command: &str) {
	let shell = &data.shell;
	let privilege = &data.privilege;
	let command = if let Some(env) = &data.env {
		format!("{env} {command}")
	} else {
		command.to_string()
	};

	let command = if let Some(privilege) = privilege {
		add_privilege(shell, privilege, &command)
	} else {
		command
	};
	println!("{}", command);
}

fn get_suggestion_error(data: &Data, command: &str) -> Result<(), String> {
	let shell = &data.shell;
	if let Some(err) = get_error_from_multiplexer(shell, &data.prompt_prefix, &data.input_command) {
		pay_respects_utils::dlog!(3, "Captured output from multiplexer: '{}'", err);
		return Err(err);
	}

	let privilege = &data.privilege;
	let command = if let Some(env) = &data.env {
		format!("{env} {command}")
	} else {
		command.to_string()
	};
	let process = match privilege {
		Some(sudo) => std::process::Command::new(sudo)
			.arg(shell)
			.arg("-c")
			.arg(command)
			.env("LC_ALL", "C")
			.output()
			.expect("failed to execute process"),
		None => shell_command(shell)
			.arg("-c")
			.arg(command)
			.env("LC_ALL", "C")
			.output()
			.expect("failed to execute process"),
	};
	let error_msg = match process.stderr.is_empty() {
		true => String::from_utf8_lossy(&process.stdout),
		false => String::from_utf8_lossy(&process.stderr),
	};
	Err(error_msg.to_string())
}
