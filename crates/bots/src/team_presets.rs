//! Local team rosters and their strictly portable representation.

use crate::error::BotError;
use crate::home::{self, BotsHome};
use crate::service::{normalized_name, validate_option, BotService};
use crate::store::{BotStore, NewBot};
use protocol::bot::PermissionMode;
use protocol::message::Event;
use protocol::team::*;
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashSet;

pub(crate) struct TeamPresets;
const FILE_CAP: usize = 64 * 1024;

fn json_error(error: serde_json::Error) -> BotError {
    BotError::invalid(format!("Invalid team JSON: {error}"))
}

fn encode(value: &impl Serialize) -> Result<String, BotError> {
    serde_json::to_string(value).map_err(json_error)
}

fn name(value: &str) -> Result<(), BotError> {
    home::validate_name(value)?;
    if value.len() > 80 {
        return Err(BotError::invalid(
            "team and bot names must be at most 80 bytes",
        ));
    }
    Ok(())
}

fn guidance(value: &str) -> Result<(), BotError> {
    if value.len() > 2048 || value.chars().any(|ch| ch.is_control() && ch != '\n') {
        return Err(BotError::invalid(
            "role guidance must be at most 2 KiB without control characters",
        ));
    }
    Ok(())
}

fn member_role(value: &str) -> Result<(), BotError> {
    if value.len() > 200 || value.chars().any(char::is_control) {
        return Err(BotError::invalid(
            "member roles must be at most 200 bytes without control characters",
        ));
    }
    Ok(())
}

fn member_instructions(value: &str) -> Result<(), BotError> {
    if value.len() > MEMBER_INSTRUCTIONS_CAP
        || value.chars().any(|ch| ch.is_control() && ch != '\n')
    {
        return Err(BotError::invalid(
            "member instructions must be at most 4 KiB without control characters",
        ));
    }
    Ok(())
}

/// A member's instructions as saved: trimmed, and empty when they match the
/// app's default, so a team keeps following the default as it changes.
fn saved_member_instructions(member: &TeamMember, lead: bool) -> String {
    let text = member.instructions.trim();
    if text == default_member_instructions(lead) {
        String::new()
    } else {
        text.to_owned()
    }
}

fn instructions(value: &str) -> Result<(), BotError> {
    if value.len() > 2048 || value.chars().any(|ch| ch.is_control() && ch != '\n') {
        return Err(BotError::invalid(
            "team instructions must be at most 2 KiB without control characters",
        ));
    }
    Ok(())
}

fn members_from_roles(roles: &TeamRoles<TeamRoleSnapshot>) -> Vec<TeamMember> {
    roles
        .iter()
        .filter(|(_, member)| !member.bot_id.is_empty())
        .map(|(_, member)| TeamMember {
            bot_id: member.bot_id.clone(),
            name: member.name.clone(),
            role: String::new(),
            instructions: String::new(),
        })
        .collect()
}

/// An imported team's members, each with its slot's default role so the team
/// chat does not show them as having no role.
fn members_with_default_roles(
    roles: &TeamRoles<TeamRoleSnapshot>,
    team: &PortableTeam,
) -> Vec<TeamMember> {
    roles
        .iter()
        .filter(|(_, member)| !member.bot_id.is_empty())
        .map(|(slot, member)| {
            let mut member = TeamMember {
                bot_id: member.bot_id.clone(),
                name: member.name.clone(),
                role: slot.default_member_role().into(),
                instructions: team.roles.get(slot).instructions.clone(),
            };
            member.instructions = saved_member_instructions(&member, slot == TeamRole::Pm);
            member
        })
        .collect()
}

/// A member role the team file cannot carry: neither empty nor the default
/// for the member's PM, Dev or QA slot.
fn custom_member_role(preset: &TeamPreset, member: &TeamMember) -> bool {
    !member.role.is_empty()
        && !preset.roles.iter().any(|(slot, role)| {
            role.bot_id == member.bot_id && member.role == slot.default_member_role()
        })
}

fn normalized(mut preset: TeamPreset) -> TeamPreset {
    if preset.members.is_empty() {
        preset.members = members_from_roles(&preset.roles);
    }
    preset
}

fn permission(role: TeamRole, agent: &str) -> Result<PermissionMode, BotError> {
    let spec = crate::launch::spec_for(agent)
        .ok_or_else(|| BotError::invalid(format!("Unknown built-in agent: {agent}")))?;
    let allowed = match role {
        TeamRole::Pm | TeamRole::Qa => &[PermissionMode::ReadOnly][..],
        TeamRole::Dev => &[PermissionMode::Ask, PermissionMode::AcceptEdits],
    };
    allowed
        .iter()
        .copied()
        .find(|mode| spec.offered_modes().any(|offered| offered == *mode))
        .ok_or_else(|| BotError::invalid(format!("{agent} cannot be configured for {role:?}")))
}

/// The modes the bots of a team file get, or, for the built-in starter team,
/// each agent's usual default (Full access where offered) like a new bot.
fn modes(team: &PortableTeam, starter: bool) -> Result<TeamRoles<PermissionMode>, BotError> {
    if !starter {
        return validate(team);
    }
    check(team)?;
    let default = |slot: TeamRole| {
        let agent = &team.roles.get(slot).agent_id;
        crate::launch::spec_for(agent)
            .map(|spec| spec.default_mode())
            .ok_or_else(|| BotError::invalid(format!("Unknown built-in agent: {agent}")))
    };
    Ok(TeamRoles {
        pm: default(TeamRole::Pm)?,
        dev: default(TeamRole::Dev)?,
        qa: default(TeamRole::Qa)?,
    })
}

fn validate(team: &PortableTeam) -> Result<TeamRoles<PermissionMode>, BotError> {
    check(team)?;
    Ok(TeamRoles {
        pm: permission(TeamRole::Pm, &team.roles.pm.agent_id)?,
        dev: permission(TeamRole::Dev, &team.roles.dev.agent_id)?,
        qa: permission(TeamRole::Qa, &team.roles.qa.agent_id)?,
    })
}

fn check(team: &PortableTeam) -> Result<(), BotError> {
    if team.format != "goko-team" || team.version != 1 {
        return Err(BotError::invalid("unsupported team JSON format or version"));
    }
    name(&team.name)?;
    for (_, role) in team.roles.iter() {
        name(&role.name)?;
        home::validate_purpose(&role.purpose)?;
        if role.purpose.len() > 2048 {
            return Err(BotError::invalid("bot purpose must be at most 2 KiB"));
        }
        guidance(&role.guidance)?;
        member_instructions(&role.instructions)?;
        validate_option("model", role.model.as_deref())?;
        validate_option("effort", role.effort.as_deref())?;
    }
    Ok(())
}

fn fresh_name(name: &str, used: &mut HashSet<String>) -> String {
    for i in 1.. {
        let suffix = if i == 1 {
            String::new()
        } else {
            format!(" ({i})")
        };
        let candidate = format!(
            "{}{suffix}",
            home::truncate(name, 80 - suffix.len()).trim_end()
        );
        if used.insert(normalized_name(&candidate)) {
            return candidate;
        }
    }
    unreachable!()
}

fn used_names(service: &BotService) -> Result<(HashSet<String>, HashSet<String>), BotError> {
    let bots = service
        .store
        .bots()?
        .into_iter()
        .map(|bot| normalized_name(&bot.name))
        .collect();
    let conn = service.store.lock()?;
    let mut stmt = conn.prepare("SELECT name_key FROM bot_team_presets")?;
    let rows = stmt.query_map([], |row| row.get(0))?;
    Ok((rows.collect::<Result<_, _>>()?, bots))
}

impl TeamPresets {
    pub(crate) fn load(store: &BotStore, id: &str) -> Result<TeamPreset, BotError> {
        let raw: String = store
            .lock()?
            .query_row(
                "SELECT preset FROM bot_team_presets WHERE id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| BotError::not_found("team preset not found"))?;
        Ok(normalized(serde_json::from_str(&raw).map_err(json_error)?))
    }

    pub(crate) fn read(store: &BotStore, id: &str, revision: u64) -> Result<TeamPreset, BotError> {
        let preset = Self::load(store, id)?;
        if preset.revision != revision {
            return Err(BotError::invalid(
                "the preset changed; reload it and try again",
            ));
        }
        Ok(preset)
    }

    pub(crate) fn list(service: &BotService, before: Option<i64>) -> Result<Value, BotError> {
        let rows = {
            let conn = service.store.lock()?;
            let mut stmt = conn.prepare(
                "SELECT rowid, preset FROM bot_team_presets WHERE (?1 IS NULL OR rowid<?1) ORDER BY rowid DESC LIMIT 17",
            )?;
            let rows = stmt.query_map([before], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let mut presets = Vec::new();
        for (_, raw) in rows.iter().take(16) {
            let mut preset = normalized(serde_json::from_str(raw).map_err(json_error)?);
            let mut missing = Vec::new();
            for (role, member) in preset.roles.iter() {
                if member.bot_id.is_empty() || service.store.bot(&member.bot_id)?.is_none() {
                    missing.push(role);
                }
            }
            let mut members = Vec::new();
            for member in &preset.members {
                if let Some(bot) = service.store.bot(&member.bot_id)? {
                    members.push(TeamMember {
                        bot_id: member.bot_id.clone(),
                        name: bot.name,
                        role: member.role.clone(),
                        instructions: member.instructions.clone(),
                    });
                }
            }
            preset.members = members;
            presets.push(json!({ "preset": preset, "missing": missing }));
        }
        Ok(json!({ "presets": presets, "next": (rows.len() > 16).then(|| rows[15].0) }))
    }

    pub(crate) fn act(service: &BotService, action: TeamPresetAction) -> Result<Value, BotError> {
        match action {
            TeamPresetAction::Save {
                preset_id,
                revision,
                name: label,
                roles,
                members,
                instructions: team_instructions,
                lead_runs_workers,
                lead_answers_prompts,
                worker_agent_id,
                worker_model,
                worker_effort,
                worker_permission,
            } => {
                name(&label)?;
                let (id, revision) = match (preset_id, revision) {
                    (Some(id), Some(revision)) => {
                        (Self::read(&service.store, &id, revision)?.id, revision + 1)
                    }
                    (None, None) => (uuid::Uuid::new_v4().to_string(), 1),
                    _ => {
                        return Err(BotError::invalid(
                            "an edited preset requires its ID and revision",
                        ))
                    }
                };
                let mut seen = HashSet::new();
                for (_, role) in roles.iter() {
                    if !role.bot_id.is_empty() && !seen.insert(&role.bot_id) {
                        return Err(BotError::invalid("select three distinct bots"));
                    }
                }
                let mut members = if members.is_empty() {
                    members_from_roles(&roles)
                } else {
                    members
                };
                if members.is_empty() {
                    return Err(BotError::invalid("select at least one team member"));
                }
                let mut seen_members = HashSet::new();
                for member in &mut members {
                    if !seen_members.insert(member.bot_id.clone()) {
                        return Err(BotError::invalid("each team member can appear only once"));
                    }
                    member_role(&member.role)?;
                    member_instructions(&member.instructions)?;
                    member.instructions =
                        saved_member_instructions(member, member.bot_id == roles.pm.bot_id);
                    member.name = service.bot(&member.bot_id)?.name;
                }
                let snapshot = |slot: TeamRole| -> Result<TeamRoleSnapshot, BotError> {
                    let role = roles.get(slot);
                    guidance(&role.guidance)?;
                    if role.bot_id.is_empty() {
                        if slot == TeamRole::Pm {
                            return Err(BotError::invalid("choose a lead bot for the team"));
                        }
                        return Ok(TeamRoleSnapshot {
                            bot_id: String::new(),
                            name: String::new(),
                            guidance: role.guidance.clone(),
                        });
                    }
                    let bot = service.bot(&role.bot_id)?;
                    Ok(TeamRoleSnapshot {
                        bot_id: bot.id,
                        name: bot.name,
                        guidance: role.guidance.clone(),
                    })
                };
                let resolved = TeamRoles {
                    pm: snapshot(TeamRole::Pm)?,
                    dev: snapshot(TeamRole::Dev)?,
                    qa: snapshot(TeamRole::Qa)?,
                };
                for (_, role) in resolved.iter() {
                    if !role.bot_id.is_empty()
                        && !members.iter().any(|member| member.bot_id == role.bot_id)
                    {
                        return Err(BotError::invalid("PM, Dev and QA must be team members"));
                    }
                }
                instructions(&team_instructions)?;
                if lead_answers_prompts && !lead_runs_workers {
                    return Err(BotError::invalid(
                        "answering prompts needs the lead to run workers",
                    ));
                }
                if lead_runs_workers
                    && !members
                        .iter()
                        .any(|member| member.bot_id != resolved.pm.bot_id)
                {
                    return Err(BotError::invalid(
                        "the lead runs workers only with a second team member",
                    ));
                }
                if worker_permission.is_some() && worker_agent_id.is_empty() {
                    return Err(BotError::invalid("choose a worker agent before its mode"));
                }
                if !worker_agent_id.is_empty() {
                    let spec = crate::launch::spec_for(&worker_agent_id).ok_or_else(|| {
                        BotError::invalid(format!("Unknown built-in agent: {worker_agent_id}"))
                    })?;
                    if let Some(mode) = worker_permission {
                        if !spec.offered_modes().any(|offered| offered == mode) {
                            return Err(BotError::invalid(format!(
                                "{worker_agent_id} does not offer that worker mode"
                            )));
                        }
                    }
                }
                validate_option("model", worker_model.as_deref())?;
                validate_option("effort", worker_effort.as_deref())?;
                let preset = TeamPreset {
                    lead_runs_workers,
                    lead_answers_prompts,
                    worker_agent_id,
                    worker_model,
                    worker_effort,
                    worker_permission,
                    id,
                    revision,
                    name: label,
                    roles: resolved,
                    members,
                    instructions: team_instructions,
                };
                let conn = service.store.lock()?;
                let key = normalized_name(&preset.name);
                let taken: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM bot_team_presets WHERE name_key=?1 AND id<>?2)",
                    params![key, preset.id],
                    |row| row.get(0),
                )?;
                if taken {
                    return Err(BotError::invalid("a team preset already has that name"));
                }
                conn.execute("INSERT INTO bot_team_presets VALUES (?1,?2,?3) ON CONFLICT(id) DO UPDATE SET name_key=excluded.name_key,preset=excluded.preset",
                    params![preset.id, key, encode(&preset)?])?;
                Ok(json!(preset))
            }
            TeamPresetAction::Remove {
                preset_id,
                revision,
            } => {
                Self::read(&service.store, &preset_id, revision)?;
                service
                    .store
                    .lock()?
                    .execute("DELETE FROM bot_team_presets WHERE id=?1", [&preset_id])?;
                Ok(json!({}))
            }
            TeamPresetAction::Export {
                preset_id,
                revision,
            } => {
                let preset = Self::read(&service.store, &preset_id, revision)?;
                if preset.roles.iter().any(|(_, role)| role.bot_id.is_empty()) {
                    return Err(BotError::invalid(
                        "the team file needs a PM, Dev and QA bot; choose the missing roles before exporting",
                    ));
                }
                let omitted_team_fields = !preset.instructions.is_empty()
                    || preset.lead_runs_workers
                    || preset.lead_answers_prompts
                    || !preset.worker_agent_id.is_empty()
                    || preset.worker_model.is_some()
                    || preset.worker_effort.is_some()
                    || preset.worker_permission.is_some()
                    || preset
                        .members
                        .iter()
                        .any(|member| custom_member_role(&preset, member))
                    || preset.members.iter().any(|member| {
                        !preset
                            .roles
                            .iter()
                            .any(|(_, role)| role.bot_id == member.bot_id)
                    });
                let mut omitted_launch = false;
                let mut role = |slot| -> Result<PortableRole, BotError> {
                    let member = preset.roles.get(slot);
                    let bot = service.bot(&member.bot_id)?;
                    omitted_launch |= !bot.agent_command.is_empty() || !bot.extra_args.is_empty();
                    Ok(PortableRole {
                        purpose: service.purpose(&bot.info()),
                        name: bot.name,
                        agent_id: bot.agent_id,
                        model: bot.model,
                        effort: bot.effort,
                        guidance: member.guidance.clone(),
                        instructions: preset
                            .members
                            .iter()
                            .find(|other| other.bot_id == member.bot_id)
                            .map(|other| other.instructions.clone())
                            .unwrap_or_default(),
                    })
                };
                let team = PortableTeam {
                    format: "goko-team".into(),
                    version: 1,
                    name: preset.name,
                    roles: TeamRoles {
                        pm: role(TeamRole::Pm)?,
                        dev: role(TeamRole::Dev)?,
                        qa: role(TeamRole::Qa)?,
                    },
                };
                validate(&team)?;
                let text = serde_json::to_string_pretty(&team).map_err(json_error)? + "\n";
                if text.len() > FILE_CAP {
                    return Err(BotError::invalid("the exported file exceeds 64 KiB"));
                }
                Ok(json!({
                    "text": text,
                    "name": team.name,
                    "omitted_launch": omitted_launch,
                    "omitted_team_fields": omitted_team_fields,
                }))
            }
            TeamPresetAction::PreviewImport { text, starter } => {
                if text.len() > FILE_CAP {
                    return Err(BotError::invalid("the team file exceeds 64 KiB"));
                }
                let mut team: PortableTeam = serde_json::from_str(&text).map_err(json_error)?;
                let modes = modes(&team, starter)?;
                let (mut presets, mut bots) = used_names(service)?;
                team.name = fresh_name(&team.name, &mut presets);
                for role in [&mut team.roles.pm, &mut team.roles.dev, &mut team.roles.qa] {
                    role.name = fresh_name(&role.name, &mut bots);
                }
                Ok(json!({ "team": team, "modes": modes }))
            }
            TeamPresetAction::ConfirmImport {
                request_id,
                team,
                starter,
            } => import(service, &request_id, *team, starter),
        }
    }
}

fn import(
    service: &BotService,
    request: &str,
    team: PortableTeam,
    starter: bool,
) -> Result<Value, BotError> {
    if !uuid::Uuid::parse_str(request).is_ok_and(|id| id.to_string() == request) {
        return Err(BotError::invalid("expected a canonical import UUID"));
    }
    // A starter import keys its receipt apart from a team file's, so a retry
    // cannot switch the modes; a team file keeps the key it always had.
    let payload = if starter {
        encode(&json!({ "starter": team }))?
    } else {
        encode(&team)?
    };
    let previous: Option<(String, String)> = service
        .store
        .lock()?
        .query_row(
            "SELECT input,receipt FROM bot_team_imports WHERE id=?1",
            [request],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((input, receipt)) = previous {
        if input == payload {
            return serde_json::from_str(&receipt).map_err(json_error);
        }
        return Err(BotError::invalid(
            "this import ID already has different inputs",
        ));
    }
    if payload.len() > FILE_CAP {
        return Err(BotError::invalid("the team file exceeds 64 KiB"));
    }
    let modes = modes(&team, starter)?;
    let (presets, mut bots) = used_names(service)?;
    if presets.contains(&normalized_name(&team.name))
        || team
            .roles
            .iter()
            .any(|(_, role)| !bots.insert(normalized_name(&role.name)))
    {
        return Err(BotError::invalid(
            "a reviewed name is taken; review the team again with different names",
        ));
    }
    let mut slugs = service.store.slugs()?;
    let mut homes = Vec::new();
    let result = (|| -> Result<TeamPreset, BotError> {
        let mut conn = service.store.lock()?;
        let tx = conn.transaction()?;
        let mut insert = |slot| {
            let role = team.roles.get(slot);
            let slug = home::slug_for(&role.name, |candidate| {
                slugs
                    .iter()
                    .any(|slug| slug.eq_ignore_ascii_case(candidate))
                    || service.bots_root.join(candidate).symlink_metadata().is_ok()
            });
            let path = service.bots_root.join(&slug);
            homes.push(BotsHome::create_exclusive(
                &path,
                &role.name,
                &role.purpose,
            )?);
            slugs.push(slug.clone());
            let bot_id = BotStore::insert_bot(
                &tx,
                NewBot {
                    name: role.name.clone(),
                    slug,
                    agent_id: role.agent_id.clone(),
                    agent_label: role.agent_id.clone(),
                    agent_command: String::new(),
                    extra_args: Vec::new(),
                    permission_mode: *modes.get(slot),
                    model: role.model.clone(),
                    effort: role.effort.clone(),
                    home_path: path.display().to_string(),
                    created_at: 0,
                },
            )?;
            Ok::<_, BotError>(TeamRoleSnapshot {
                name: role.name.clone(),
                guidance: role.guidance.clone(),
                bot_id,
            })
        };
        let roles = TeamRoles {
            pm: insert(TeamRole::Pm)?,
            dev: insert(TeamRole::Dev)?,
            qa: insert(TeamRole::Qa)?,
        };
        let preset = TeamPreset {
            id: uuid::Uuid::new_v4().to_string(),
            revision: 1,
            members: members_with_default_roles(&roles, &team),
            name: team.name,
            roles,
            instructions: String::new(),
            // The starter team is ready for work: its lead can start Dev and QA
            // as workers. A team file keeps the switch off.
            lead_runs_workers: starter,
            lead_answers_prompts: false,
            worker_agent_id: String::new(),
            worker_model: None,
            worker_effort: None,
            worker_permission: None,
        };
        let record = encode(&preset)?;
        tx.execute(
            "INSERT INTO bot_team_presets VALUES (?1,?2,?3)",
            params![preset.id, normalized_name(&preset.name), record],
        )?;
        tx.execute(
            "INSERT INTO bot_team_imports VALUES (?1,?2,?3)",
            params![request, payload, record],
        )?;
        tx.commit()?;
        Ok(preset)
    })();
    match result {
        Ok(preset) => {
            for (_, role) in preset.roles.iter() {
                if let Ok(bot) = service.bot(&role.bot_id) {
                    let mut info = bot.info();
                    info.purpose = service.purpose(&info);
                    service.emit(Event::BotUpdated { bot: info });
                }
            }
            Ok(json!(preset))
        }
        Err(error) => {
            for home in homes {
                let _ = home.remove();
            }
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::test_support::TempDir;

    #[test]
    fn a_failed_bot_insert_rolls_back_the_team_and_its_homes() {
        let dir = TempDir::new("team-import-rollback");
        let service = BotService::open(dir.path()).unwrap();
        service
            .store
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER fail_second_bot BEFORE INSERT ON bots
             WHEN NEW.name = 'Developer' BEGIN SELECT RAISE(ABORT, 'test failure'); END;",
            )
            .unwrap();
        let role = |name: &str| PortableRole {
            name: name.into(),
            purpose: String::new(),
            guidance: String::new(),
            agent_id: "devin".into(),
            model: None,
            effort: None,
            instructions: String::new(),
        };
        let team = PortableTeam {
            format: "goko-team".into(),
            version: 1,
            name: "Checkout".into(),
            roles: TeamRoles {
                pm: role("Planner"),
                dev: role("Developer"),
                qa: role("Reviewer"),
            },
        };
        let key = "90642651-17c6-407a-881e-444c6093f169";
        assert!(import(&service, key, team.clone(), false).is_err());
        assert!(service.store.bots().unwrap().is_empty());
        assert_eq!(service.bots_root.read_dir().unwrap().count(), 0);
        assert_eq!(
            TeamPresets::list(&service, None).unwrap()["presets"],
            json!([])
        );
        service
            .store
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_second_bot")
            .unwrap();
        assert!(import(&service, key, team, false).is_ok());
        assert_eq!(service.store.bots().unwrap().len(), 3);
    }

    #[test]
    fn the_starter_team_gives_every_agent_its_usual_default_mode() {
        for agent in ["devin", "claude", "opencode", "gemini", "codex"] {
            let team = starter_team(agent);
            let modes = modes(&team, true).unwrap();
            let default = crate::launch::spec_for(agent).unwrap().default_mode();
            assert_eq!(default, PermissionMode::FullAccess, "{agent}");
            for (_, mode) in modes.iter() {
                assert_eq!(*mode, default, "{agent}");
            }
        }
        // The same roles as a team file still get the safe import modes.
        let safe = modes(&starter_team("claude"), false).unwrap();
        assert_eq!(safe.pm, PermissionMode::ReadOnly);
        assert_eq!(safe.dev, PermissionMode::Ask);
        assert_eq!(safe.qa, PermissionMode::ReadOnly);
        assert!(modes(&starter_team("missing-agent"), true).is_err());
    }

    fn confirm(service: &BotService, request: &str, preview: &Value) -> TeamPreset {
        confirm_with(service, request, preview, true)
    }

    fn confirm_with(
        service: &BotService,
        request: &str,
        preview: &Value,
        starter: bool,
    ) -> TeamPreset {
        let team: PortableTeam = serde_json::from_value(preview["team"].clone()).unwrap();
        let preset = TeamPresets::act(
            service,
            TeamPresetAction::ConfirmImport {
                request_id: request.into(),
                team: Box::new(team),
                starter,
            },
        )
        .unwrap();
        serde_json::from_value(preset).unwrap()
    }

    fn preview(service: &BotService, agent: &str) -> Value {
        let text = serde_json::to_string(&starter_team(agent)).unwrap();
        TeamPresets::act(
            service,
            TeamPresetAction::PreviewImport {
                text,
                starter: true,
            },
        )
        .unwrap()
    }

    #[test]
    fn a_starter_team_imports_lead_dev_and_qa_with_roles_and_stays_editable() {
        let dir = TempDir::new("team-starter");
        let service = BotService::open(dir.path()).unwrap();
        let first = preview(&service, "claude");
        assert_eq!(
            first["modes"],
            json!({"pm":"full-access","dev":"full-access","qa":"full-access"})
        );
        let request = "1b0e6d0e-5d3c-4d43-9a39-0f3b1c8f6a11";
        let preset = confirm(&service, request, &first);
        assert_eq!(confirm(&service, request, &first).id, preset.id);
        assert_eq!(service.store.bots().unwrap().len(), 3);
        assert_eq!(preset.name, "Starter team");
        assert!(preset.lead_runs_workers);
        assert!(!preset.lead_answers_prompts);
        let names: Vec<_> = preset.members.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["Lead", "Dev", "QA"]);
        for (slot, role) in preset.roles.iter() {
            let member = preset
                .members
                .iter()
                .find(|member| member.bot_id == role.bot_id)
                .unwrap();
            assert_eq!(member.role, slot.default_member_role());
            assert!(!role.guidance.is_empty());
            let bot = service.bot(&role.bot_id).unwrap();
            assert_eq!(bot.agent_id, "claude");
            assert_eq!(bot.permission_mode, PermissionMode::FullAccess);
            assert!(!service.purpose(&bot.info()).is_empty());
        }
        // Default member roles are not custom roles a team file would drop.
        assert!(!preset
            .members
            .iter()
            .any(|member| custom_member_role(&preset, member)));
        // The file cannot carry the lead switch, so export says so.
        let export = TeamPresets::act(
            &service,
            TeamPresetAction::Export {
                preset_id: preset.id.clone(),
                revision: preset.revision,
            },
        )
        .unwrap();
        assert_eq!(export["omitted_team_fields"], true);

        // The owner can drop QA, rename a role and save; the QA bot stays.
        let qa = preset.roles.qa.bot_id.clone();
        let mut members = preset.members.clone();
        members.retain(|member| member.bot_id != qa);
        members[1].role = "Backend developer".into();
        let mut roles = preset.roles.clone();
        roles.qa = TeamRoleSnapshot {
            bot_id: String::new(),
            name: String::new(),
            guidance: String::new(),
        };
        let saved = TeamPresets::act(
            &service,
            TeamPresetAction::Save {
                preset_id: Some(preset.id.clone()),
                revision: Some(preset.revision),
                name: preset.name.clone(),
                roles: Box::new(roles),
                members,
                instructions: String::new(),
                lead_runs_workers: false,
                lead_answers_prompts: false,
                worker_agent_id: String::new(),
                worker_model: None,
                worker_effort: None,
                worker_permission: None,
            },
        )
        .unwrap();
        let saved: TeamPreset = serde_json::from_value(saved).unwrap();
        assert_eq!(saved.members.len(), 2);
        assert_eq!(saved.members[1].role, "Backend developer");
        assert!(service.bot(&qa).is_ok());

        // A second starter team gets fresh names, and Codex may lead it.
        let second = preview(&service, "codex");
        assert_eq!(second["team"]["name"], "Starter team (2)");
        assert_eq!(second["team"]["roles"]["pm"]["name"], "Lead (2)");
        let second = confirm(&service, "4d2b6c1e-3f0a-4a8e-9a55-2b7c0d9e1f33", &second);
        let lead = service.bot(&second.roles.pm.bot_id).unwrap();
        assert_eq!(lead.agent_id, "codex");
        assert_eq!(lead.permission_mode, PermissionMode::FullAccess);
    }

    #[test]
    fn member_instructions_are_saved_only_when_they_differ_from_the_default() {
        let dir = TempDir::new("team-member-instructions");
        let service = BotService::open(dir.path()).unwrap();
        let first = preview(&service, "claude");
        let preset = confirm(&service, "7c1f2a3b-4d5e-4f60-8a71-92b3c4d5e6f7", &first);
        let save = |preset: &TeamPreset, members: Vec<TeamMember>| {
            TeamPresets::act(
                &service,
                TeamPresetAction::Save {
                    preset_id: Some(preset.id.clone()),
                    revision: Some(preset.revision),
                    name: preset.name.clone(),
                    roles: Box::new(preset.roles.clone()),
                    members,
                    instructions: String::new(),
                    lead_runs_workers: true,
                    lead_answers_prompts: false,
                    worker_agent_id: String::new(),
                    worker_model: None,
                    worker_effort: None,
                    worker_permission: None,
                },
            )
            .map(|saved| serde_json::from_value::<TeamPreset>(saved).unwrap())
        };
        let mut members = preset.members.clone();
        // The lead's box still shows the lead default; the dev's was edited.
        members[0].instructions = format!("{DEFAULT_LEAD_INSTRUCTIONS}\n");
        members[1].instructions = "  Only answer about tests.  ".into();
        members[2].instructions = DEFAULT_MEMBER_INSTRUCTIONS.into();
        let saved = save(&preset, members.clone()).unwrap();
        let texts: Vec<_> = saved
            .members
            .iter()
            .map(|member| member.instructions.as_str())
            .collect();
        assert_eq!(texts, ["", "Only answer about tests.", ""]);
        let stored = TeamPresets::load(&service.store, &saved.id).unwrap();
        assert_eq!(stored.members[1].instructions, "Only answer about tests.");
        assert_eq!(
            stored.members[0].instructions_or_default(true),
            DEFAULT_LEAD_INSTRUCTIONS
        );
        // The team file carries them, and an import gives them back; the
        // defaults stay out of the file.
        let export = TeamPresets::act(
            &service,
            TeamPresetAction::Export {
                preset_id: saved.id.clone(),
                revision: saved.revision,
            },
        )
        .unwrap();
        let file: PortableTeam = serde_json::from_str(export["text"].as_str().unwrap()).unwrap();
        assert_eq!(file.roles.pm.instructions, "");
        assert_eq!(file.roles.dev.instructions, "Only answer about tests.");
        assert_eq!(file.roles.qa.instructions, "");
        let mut copy = file.clone();
        copy.name = "Copy".into();
        for role in [&mut copy.roles.pm, &mut copy.roles.dev, &mut copy.roles.qa] {
            role.name = format!("{} copy", role.name);
        }
        let preview = TeamPresets::act(
            &service,
            TeamPresetAction::PreviewImport {
                text: serde_json::to_string(&copy).unwrap(),
                starter: false,
            },
        )
        .unwrap();
        let imported = confirm_with(
            &service,
            "2a3b4c5d-6e7f-4a81-9b2c-3d4e5f6a7b8c",
            &preview,
            false,
        );
        let texts: Vec<_> = imported
            .members
            .iter()
            .map(|member| member.instructions.as_str())
            .collect();
        assert_eq!(texts, ["", "Only answer about tests.", ""]);
        // An older file has no instructions at all and still imports.
        let mut old: serde_json::Value = serde_json::to_value(&file).unwrap();
        old["name"] = json!("Old");
        for slot in ["pm", "dev", "qa"] {
            old["roles"][slot]["name"] = json!(format!("{slot} old"));
            old["roles"][slot]
                .as_object_mut()
                .unwrap()
                .remove("instructions");
        }
        let preview = TeamPresets::act(
            &service,
            TeamPresetAction::PreviewImport {
                text: old.to_string(),
                starter: false,
            },
        )
        .unwrap();
        let imported = confirm_with(
            &service,
            "3b4c5d6e-7f80-4a92-8c3d-4e5f6a7b8c9d",
            &preview,
            false,
        );
        assert!(imported
            .members
            .iter()
            .all(|member| member.instructions.is_empty()));

        members[1].instructions = "x".repeat(MEMBER_INSTRUCTIONS_CAP + 1);
        let err = save(&saved, members).unwrap_err();
        assert!(err.to_string().contains("member instructions"), "{err}");
    }
}
