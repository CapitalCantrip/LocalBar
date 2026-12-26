use localbar_core::manager::InstanceSnapshot;
use uuid::Uuid;

pub fn find<'a>(instances: &'a [InstanceSnapshot], wanted: &str) -> Result<&'a InstanceSnapshot, String> {
    let by_id = Uuid::parse_str(wanted).ok().and_then(|id| instances.iter().find(|i| i.id == id));
    if let Some(instance) = by_id {
        return Ok(instance);
    }
    let named: Vec<&InstanceSnapshot> = instances.iter().filter(|i| i.name == wanted).collect();
    match named.as_slice() {
        [] => Err(format!("no instance is called \"{wanted}\"; `localbar status` lists them")),
        [only] => Ok(only),
        several => Err(ambiguous(wanted, several)),
    }
}

fn ambiguous(wanted: &str, several: &[&InstanceSnapshot]) -> String {
    let choices: Vec<String> = several.iter().map(|i| format!("  {} (port {})", i.id, i.port)).collect();
    format!("{} instances are called \"{wanted}\"; use an id instead:\n{}", several.len(), choices.join("\n"))
}

#[cfg(test)]
mod tests {
    use localbar_core::types::{InstancePhase, ServerType};

    use super::*;

    fn named(name: &str, port: u16) -> InstanceSnapshot {
        InstanceSnapshot {
            id: Uuid::new_v4(),
            name: name.into(),
            server_type: ServerType::MlxLm,
            host: "127.0.0.1".into(),
            port,
            server_port: None,
            phase: InstancePhase::Stopped,
            pid: None,
        }
    }

    #[test]
    fn an_instance_is_found_by_name_or_by_id() {
        let all = [named("Work", 1), named("Personal", 2)];
        assert_eq!(find(&all, "Personal").unwrap().port, 2);
        assert_eq!(find(&all, &all[0].id.to_string()).unwrap().port, 1);
    }

    #[test]
    fn an_unknown_name_is_repeated_in_the_error() {
        assert!(find(&[named("Work", 1)], "Wrok").unwrap_err().contains("\"Wrok\""));
    }

    #[test]
    fn an_ambiguous_name_lists_the_ids_to_choose_from() {
        let all = [named("Work", 1), named("Work", 2)];
        let message = find(&all, "Work").unwrap_err();
        assert!(all.iter().all(|i| message.contains(&i.id.to_string())), "{message}");
    }
}
