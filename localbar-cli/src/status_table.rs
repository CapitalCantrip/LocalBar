use localbar_core::manager::InstanceSnapshot;
use localbar_core::types::{InstancePhase, ServerType};

const HEADINGS: [&str; 5] = ["NAME", "TYPE", "PORT", "PHASE", "PID"];
const NO_PID: &str = "-";
const COLUMN_GAP: &str = "  ";

type Row = [String; 5];

pub fn render(instances: &[InstanceSnapshot]) -> String {
    if instances.is_empty() {
        return "No instances yet. Add one in the LocalBar app.".to_string();
    }
    let mut rows = vec![HEADINGS.map(str::to_string)];
    rows.extend(instances.iter().map(row));
    let widths: [usize; 5] =
        std::array::from_fn(|column| rows.iter().map(|r| r[column].chars().count()).max().unwrap_or(0));
    let table = rows.iter().map(|r| line(r, &widths));
    table.chain(instances.iter().filter_map(problem)).collect::<Vec<_>>().join("\n")
}

fn row(instance: &InstanceSnapshot) -> Row {
    [
        instance.name.clone(),
        type_name(instance.server_type).to_string(),
        instance.port.to_string(),
        phase_name(&instance.phase).to_string(),
        instance.pid.map_or(NO_PID.to_string(), |pid| pid.to_string()),
    ]
}

fn line(row: &Row, widths: &[usize; 5]) -> String {
    let cells: Vec<String> = row.iter().zip(widths).map(|(cell, width)| format!("{cell:<width$}")).collect();
    cells.join(COLUMN_GAP).trim_end().to_string()
}

fn problem(instance: &InstanceSnapshot) -> Option<String> {
    match &instance.phase {
        InstancePhase::Error(e) => Some(format!("{}: {}", instance.name, e.message)),
        _ => None,
    }
}

fn type_name(server_type: ServerType) -> &'static str {
    match server_type {
        ServerType::MlxLm => "mlx-lm",
        ServerType::Ollama => "ollama",
        ServerType::External => "external",
    }
}

fn phase_name(phase: &InstancePhase) -> &'static str {
    match phase {
        InstancePhase::Stopped => "Stopped",
        InstancePhase::Starting => "Starting",
        InstancePhase::Running => "Running",
        InstancePhase::Stopping => "Stopping",
        InstancePhase::SwitchingModel => "Switching model",
        InstancePhase::Error(_) => "Error",
    }
}

#[cfg(test)]
mod tests {
    use localbar_core::types::{InstanceError, InstanceErrorKind};
    use uuid::Uuid;

    use super::*;

    fn snapshot(name: &str, phase: InstancePhase, pid: Option<u32>) -> InstanceSnapshot {
        InstanceSnapshot {
            id: Uuid::new_v4(),
            name: name.into(),
            server_type: ServerType::MlxLm,
            host: "127.0.0.1".into(),
            port: 8080,
            phase,
            pid,
        }
    }

    #[test]
    fn columns_line_up_and_a_missing_pid_is_a_dash() {
        let table = render(&[
            snapshot("Work", InstancePhase::Running, Some(42)),
            snapshot("Long name", InstancePhase::Stopped, None),
        ]);
        assert_eq!(
            table,
            "NAME       TYPE    PORT  PHASE    PID\n\
             Work       mlx-lm  8080  Running  42\n\
             Long name  mlx-lm  8080  Stopped  -"
        );
    }

    #[test]
    fn an_errors_reason_is_printed_below_the_table() {
        let error = InstanceError { kind: InstanceErrorKind::LaunchFailed, message: "it broke".into() };
        assert!(render(&[snapshot("Work", InstancePhase::Error(error), None)]).ends_with("\nWork: it broke"));
    }
}
