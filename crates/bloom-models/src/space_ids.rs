//! IDs of spaces (Bloom profiles) and their members. Here because both the settings migration and
//! the spaces themselves derive them, and must agree.

use uuid::Uuid;

const NAMESPACE: Uuid = Uuid::from_u128(0xa3f7c2e1_9b4d_5e8a_b1c6_2d4f8a0e7b93);

/// The same for the same connection, so that repeating a migration changes nothing.
pub fn deterministic_space_id(connection_id: &str) -> String {
    Uuid::new_v5(&NAMESPACE, format!("bloom-profile\n{}", connection_id.trim()).as_bytes()).to_string()
}

pub fn deterministic_member_id(space_id: &str, connection_id: &str) -> String {
    let identity = format!("bloom-member\n{}\n{}", space_id.trim(), connection_id.trim());
    Uuid::new_v5(&NAMESPACE, identity.as_bytes()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_the_ones_in_saved_settings() {
        let space = deterministic_space_id(" connection-1 ");
        assert_eq!(space, "ad7576d1-9f6b-5f16-bf89-b3ee80bddaad");
        assert_eq!(deterministic_member_id(&space, "connection-1"), "5a3a1d6b-1923-5862-b79e-8568ee00cd01");
    }
}
