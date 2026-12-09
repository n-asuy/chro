use super::backend::Backend;

use super::{ComposerSuggestionContent, ComposerSuggestionKind, ComposerSuggestionRequest};

pub(super) async fn load_composer_suggestions(
    client: &Backend,
    request: &ComposerSuggestionRequest,
) -> anyhow::Result<ComposerSuggestionContent> {
    let skills_future = async {
        if request.load_skills {
            client
                .list_skills(request.workspace_path.clone())
                .await
                .map(|envelope| Some(envelope.skills))
        } else {
            Ok(None)
        }
    };
    let files_future = async {
        if request.kind != ComposerSuggestionKind::At {
            return Ok(Vec::new());
        }
        let project_id = if let Some(project_id) = request.project_id {
            project_id
        } else if let Some(workspace_path) = request
            .workspace_path
            .as_ref()
            .filter(|path| !path.is_empty())
        {
            // A freshly opened native workspace can predate the backend's
            // project row. The renderer already has a route project by the
            // time this popover opens; ensure it lazily here so native file
            // suggestions have the same behavior on a first-run workspace.
            client.ensure_project(workspace_path.clone()).await?.id
        } else {
            return Ok(Vec::new());
        };
        client
            .search_project(project_id, &suggestion_search_query(&request.query))
            .await
            .map(|response| response.results)
    };
    let (skills, files) = futures::join!(skills_future, files_future);
    Ok(merge_suggestions(skills, files))
}

fn suggestion_search_query(query: &str) -> backend_protocol::ProjectSearchQuery {
    let empty = query.trim().is_empty();
    backend_protocol::ProjectSearchQuery {
        q: query.to_string(),
        mode: None,
        kind: None,
        case: None,
        sort: None,
        limit: empty.then_some(5),
        files_only: empty.then_some(true),
    }
}

fn merge_suggestions(
    skills: anyhow::Result<Option<Vec<backend_protocol::SkillSummary>>>,
    files: anyhow::Result<Vec<backend_protocol::ProjectSearchResult>>,
) -> ComposerSuggestionContent {
    let error = skills
        .as_ref()
        .err()
        .or_else(|| files.as_ref().err())
        .map(ToString::to_string);
    ComposerSuggestionContent {
        skills: skills.ok().flatten(),
        files: files.unwrap_or_default(),
        error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_suggestion_failures_keep_the_successful_source() {
        let content = merge_suggestions(Ok(None), Err(anyhow::anyhow!("search unavailable")));
        assert_eq!(content.error.as_deref(), Some("search unavailable"));
        let file = backend_protocol::ProjectSearchResult {
            path: "src/nested.rs".into(),
            is_file: true,
            match_type: "FileName".into(),
            line_matches: vec![],
            modified_at: None,
        };
        let content = merge_suggestions(
            Err(anyhow::anyhow!("skills unavailable")),
            Ok(vec![file.clone()]),
        );
        assert_eq!(content.files, vec![file]);
        assert_eq!(content.skills, None);
    }

    #[test]
    fn empty_file_search_is_recursive_ranked_and_files_only() {
        let query = suggestion_search_query("");
        assert_eq!(query.q, "");
        assert_eq!(query.files_only, Some(true));
        assert_eq!(query.limit, Some(5));
        let query = suggestion_search_query("nested");
        assert_eq!(query.files_only, None);
        assert_eq!(query.limit, None);
    }
}
