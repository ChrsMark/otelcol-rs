//! Container image / id helpers shared by the k8s components.

/// `Repository` and `Tag` as upstream's `docker.ParseImageName`: the tag defaults to "latest"
/// and a digest is dropped.
pub fn parse_image(image: &str) -> Option<(String, String)> {
    let image = image.trim();
    if image.is_empty() {
        return None;
    }
    let no_digest = image.split('@').next().unwrap_or(image);
    let last_slash = no_digest.rfind('/').map(|i| i + 1).unwrap_or(0);
    let (repo, tag) = match no_digest[last_slash..].rfind(':') {
        Some(i) => (&no_digest[..last_slash + i], &no_digest[last_slash + i + 1..]),
        None => (no_digest, "latest"),
    };
    if repo.is_empty() || tag.is_empty() {
        return None;
    }
    Some((repo.to_string(), tag.to_string()))
}

/// Removes the runtime prefix of a container id (`containerd://abc` -> `abc`).
pub fn strip_runtime_prefix(id: &str) -> String {
    match id.split_once("://") {
        Some((_, rest)) if !rest.contains("://") => rest.to_string(),
        _ => id.to_string(),
    }
}
