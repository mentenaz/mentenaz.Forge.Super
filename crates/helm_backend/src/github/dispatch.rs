//! Starting a workflow by hand: the workflow files as a branch or tag has
//! them, and the request that starts one.

use serde::Deserialize;
use serde_json::json;

use super::api::{GraphQlAnswer, fetch, graphql_failure, perform};
use super::requests::{self, ApiRequest};
use super::{GhError, GhState};

/// Every workflow file in one request, where the REST API takes one each.
const QUERY: &str = "\
query($owner: String!, $name: String!, $expression: String!) {
  repository(owner: $owner, name: $name) {
    object(expression: $expression) {
      ... on Tree { entries { name object { ... on Blob { text } } } }
    }
  }
}";

/// A file in `.github/workflows`.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkflowFile {
    pub name: String,
    pub text: String,
}

#[derive(Deserialize)]
struct Data {
    repository: Option<RepositoryData>,
}

#[derive(Deserialize)]
struct RepositoryData {
    object: Option<Tree>,
}

#[derive(Deserialize)]
struct Tree {
    #[serde(default)]
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    object: Option<Blob>,
}

#[derive(Deserialize)]
struct Blob {
    text: Option<String>,
}

fn files_request(owner: &str, name: &str, ref_name: &str) -> ApiRequest {
    requests::graphql(
        QUERY,
        json!({
            "owner": owner,
            "name": name,
            "expression": format!("{ref_name}:.github/workflows"),
        }),
    )
}

fn files(data: Data) -> Vec<WorkflowFile> {
    data.repository
        .and_then(|repository| repository.object)
        .map(|tree| tree.entries)
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| entry.name.ends_with(".yml") || entry.name.ends_with(".yaml"))
        .filter_map(|entry| {
            Some(WorkflowFile {
                text: entry.object?.text?,
                name: entry.name,
            })
        })
        .collect()
}

pub async fn gh_get_workflow_files(
    owner: &str,
    name: &str,
    ref_name: &str,
    state: &GhState,
) -> Result<Vec<WorkflowFile>, GhError> {
    let answer: GraphQlAnswer<Data> = fetch(state, files_request(owner, name, ref_name)).await?;
    match answer.data {
        Some(data) => Ok(files(data)),
        None => Err(graphql_failure(answer.errors, "read the workflows")
            .unwrap_or_else(|| GhError::Other("GitHub sent no workflows.".into()))),
    }
}

/// Starts the workflow in file `workflow` on a branch or tag.
pub async fn gh_dispatch_workflow(
    owner: &str,
    name: &str,
    workflow: &str,
    ref_name: &str,
    inputs: Vec<(String, String)>,
    state: &GhState,
) -> Result<(), GhError> {
    let request = requests::dispatch_workflow(owner, name, workflow, ref_name, inputs);
    perform(state, request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_workflow_files_of_a_ref_are_read_together() {
        let request = files_request("o", "r", "dev-v1");
        let body = request.body.unwrap();
        assert_eq!(body["variables"]["expression"], "dev-v1:.github/workflows");
        let data: Data = serde_json::from_value(json!({ "repository": { "object": {
            "entries": [
                { "name": "a.yml", "object": { "text": "on: push" } },
                { "name": "notes.md", "object": { "text": "x" } },
                { "name": "folder", "object": {} }
            ]
        } } }))
        .unwrap();
        assert_eq!(
            files(data),
            vec![WorkflowFile {
                name: "a.yml".into(),
                text: "on: push".into()
            }]
        );
    }

    #[test]
    fn inputs_are_sent_as_text() {
        let request = requests::dispatch_workflow(
            "o",
            "r",
            "build.yml",
            "main",
            vec![("tag".into(), "dev-v1".into())],
        );
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.path,
            "/repos/o/r/actions/workflows/build.yml/dispatches"
        );
        assert_eq!(
            request.body.unwrap(),
            json!({ "ref": "main", "inputs": { "tag": "dev-v1" } })
        );
    }
}
