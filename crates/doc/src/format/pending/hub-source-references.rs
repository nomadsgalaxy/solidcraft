//! Linked components may retain a backend-neutral source reference (backend, source, item and
//! optional revision), without a credential or device cache path. Older designs have no reference
//! and keep their file links unchanged. Provider-managed links keep their imported bodies embedded.
//! The last release opens such a design with a newer-format warning and preserves unread fields.
