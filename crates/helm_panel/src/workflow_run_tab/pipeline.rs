//! Where each job of a run sits in the graph, and which waits for which. The
//! jobs API does not say, so it is read from the workflow file's `needs:`.

use std::collections::HashMap;

/// Space between columns and between the jobs of one column.
const COLUMN: f32 = 260.;
const ROW: f32 = 100.;

#[derive(Debug, Default, PartialEq)]
pub(super) struct Placed {
    /// One position for each job, in the order given.
    pub(super) positions: Vec<(f32, f32)>,
    /// Pairs of indexes into the jobs: the first must finish before the
    /// second starts.
    pub(super) edges: Vec<(usize, usize)>,
}

/// One job as the workflow file declares it.
struct Declared {
    key: String,
    name: String,
    needs: Vec<String>,
}

fn declared(workflow: &str) -> Vec<Declared> {
    let Ok(document) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(workflow) else {
        return Vec::new();
    };
    let Some(jobs) = document.get("jobs").and_then(|jobs| jobs.as_mapping()) else {
        return Vec::new();
    };
    jobs.iter()
        .filter_map(|(key, job)| {
            let key = key.as_str()?.to_string();
            let name = job
                .get("name")
                .and_then(|name| name.as_str())
                .unwrap_or(&key)
                .to_string();
            let needs = match job.get("needs") {
                Some(serde_yaml_ng::Value::String(one)) => vec![one.clone()],
                Some(serde_yaml_ng::Value::Sequence(many)) => many
                    .iter()
                    .filter_map(|one| one.as_str().map(str::to_string))
                    .collect(),
                _ => Vec::new(),
            };
            Some(Declared { key, name, needs })
        })
        .collect()
}

/// Whether the job GitHub calls `shown` is the one declared as `name`. A
/// matrix adds " (values)", a called workflow " / job", and an expression in
/// the name is only known once it has run.
fn is_named(shown: &str, name: &str) -> bool {
    if let Some((before, rest)) = name.split_once("${{") {
        let after = rest.rsplit_once("}}").map_or("", |(_, after)| after);
        return !(before.is_empty() && after.is_empty())
            && shown.starts_with(before)
            && shown.ends_with(after);
    }
    shown == name
        || shown
            .strip_prefix(name)
            .is_some_and(|rest| rest.starts_with(" (") || rest.starts_with(" / "))
}

/// Places `jobs` left to right: each a column after what it waits for.
/// Without a workflow file, or for jobs it does not account for, they stand
/// in the first column.
pub(super) fn place(jobs: &[&str], workflow: Option<&str>) -> Placed {
    let declared = workflow.map(declared).unwrap_or_default();
    if declared.is_empty() {
        return Placed {
            positions: (0..jobs.len()).map(|ix| (ix as f32 * COLUMN, 0.)).collect(),
            edges: Vec::new(),
        };
    }
    let index: HashMap<&str, usize> = declared
        .iter()
        .enumerate()
        .map(|(ix, job)| (job.key.as_str(), ix))
        .collect();
    // The longest way to each declared job. Bounded by the number of jobs,
    // so that a file with a cycle still ends.
    let mut depth = vec![0; declared.len()];
    for _ in 0..declared.len() {
        for (ix, job) in declared.iter().enumerate() {
            for need in &job.needs {
                if let Some(&from) = index.get(need.as_str()) {
                    depth[ix] = depth[ix].max((depth[from] + 1).min(declared.len()));
                }
            }
        }
    }
    let of_job: Vec<Option<usize>> = jobs
        .iter()
        .map(|shown| declared.iter().position(|job| is_named(shown, &job.name)))
        .collect();

    let mut filled: HashMap<usize, usize> = HashMap::new();
    let positions = of_job
        .iter()
        .map(|found| {
            let column = found.map_or(0, |ix| depth[ix]);
            let row = filled.entry(column).or_default();
            let position = (column as f32 * COLUMN, *row as f32 * ROW);
            *row += 1;
            position
        })
        .collect();
    let mut edges = Vec::new();
    for (to, found) in of_job.iter().enumerate() {
        let Some(found) = found else { continue };
        for need in &declared[*found].needs {
            let Some(&from_declared) = index.get(need.as_str()) else {
                continue;
            };
            edges.extend(
                of_job
                    .iter()
                    .enumerate()
                    .filter(|(_, other)| **other == Some(from_declared))
                    .map(|(from, _)| (from, to)),
            );
        }
    }
    Placed { positions, edges }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jobs_follow_what_they_need() {
        let workflow = "
jobs:
  prepare: { runs-on: x }
  build:
    needs: prepare
    name: Build ${{ matrix.os }}
  publish:
    needs: [build]
";
        let placed = place(
            &["prepare", "Build linux", "Build windows", "publish"],
            Some(workflow),
        );
        assert_eq!(
            placed.positions,
            [(0., 0.), (260., 0.), (260., 100.), (520., 0.)]
        );
        assert_eq!(placed.edges, [(0, 1), (0, 2), (1, 3), (2, 3)]);
    }

    #[test]
    fn without_a_workflow_file_jobs_stand_in_a_row() {
        let placed = place(&["a", "b"], None);
        assert_eq!(placed.positions, [(0., 0.), (260., 0.)]);
        assert!(placed.edges.is_empty());
    }
}
