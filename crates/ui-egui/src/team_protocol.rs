//! Shared Teams portal protocol helpers. CAD browsing belongs to Parts library.

/// Server limits count Unicode scalars; HTML's maxlength counts UTF-16 code units.
pub fn link_password_valid(password: &str) -> bool {
    (8..=256).contains(&password.chars().take(257).count())
}

pub fn activity_label(kind: &str) -> &str {
    match kind {
        "save" => crate::tr!("ui.save"),
        "upload" => crate::tr!("teams.upload_files"),
        "delete" => crate::tr!("ui.delete"),
        "restore" => crate::tr!("teams.restore"),
        "move" => crate::tr!("teams.rename_or_move"),
        "comment" => crate::tr!("teams.comment_text"),
        "comment.resolve" => crate::tr!("teams.resolve_thread"),
        "comment.delete" => crate::tr!("ui.delete"),
        "link.create" => crate::tr!("teams.create_link"),
        "link.revoke" => crate::tr!("teams.revoke"),
        "link.decide" | "share.decide" => crate::tr!("teams.share_approvals"),
        _ => crate::tr!("teams.activity"),
    }
}
