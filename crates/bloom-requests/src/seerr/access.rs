//! What a Seerr user may do.

use bloom_models::requests::RequestMediaType;

/// Seerr's permission bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Permissions(pub u64);

impl Permissions {
    const ADMIN: u64 = 1 << 1;
    const MANAGE_REQUESTS: u64 = 1 << 4;
    const REQUEST: u64 = 1 << 5;
    const AUTO_APPROVE: u64 = 1 << 7;
    const REQUEST_4K: u64 = 1 << 10;
    const REQUEST_ADVANCED: u64 = 1 << 13;
    const AUTO_APPROVE_4K: u64 = 1 << 15;
    const REQUEST_MOVIE: u64 = 1 << 18;

    /// Administrators may do everything.
    fn any(self, bits: u64) -> bool { self.0 & (bits | Self::ADMIN) != 0 }

    /// Each of these comes as three bits: for all titles, for movies, for series.
    fn by_type(self, all: u64, movie: u64, media_type: RequestMediaType) -> bool {
        self.any(all | match media_type { RequestMediaType::Movie => movie, RequestMediaType::Tv => movie << 1 })
    }

    pub fn can_request(self, media_type: RequestMediaType, is_4k: bool) -> bool {
        if is_4k { self.by_type(Self::REQUEST_4K, Self::REQUEST_4K << 1, media_type) }
        else { self.by_type(Self::REQUEST, Self::REQUEST_MOVIE, media_type) }
    }

    /// Requests skip the approval queue.
    pub fn auto_approves(self, media_type: RequestMediaType, is_4k: bool) -> bool {
        let all = if is_4k { Self::AUTO_APPROVE_4K } else { Self::AUTO_APPROVE };
        self.any(Self::MANAGE_REQUESTS) || self.by_type(all, all << 1, media_type)
    }

    /// May choose server, profile, folder and tags. Seerr ignores the choice otherwise.
    pub fn can_choose_options(self) -> bool { self.any(Self::REQUEST_ADVANCED | Self::MANAGE_REQUESTS) }
}

/// The user behind the API key; Seerr's own key belongs to its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeerrAccount { pub id: i64, pub name: String, pub permissions: Permissions }

/// How many titles (or seasons, for series) the user may still request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Quota {
    /// The window it counts over.
    pub days: Option<i32>,
    /// `None` for no limit.
    pub limit: Option<i32>,
    pub used: i32,
    pub remaining: Option<i32>,
    /// Nothing more until older requests leave the window.
    pub restricted: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Quotas { pub movie: Quota, pub tv: Quota }

impl Quotas {
    pub fn of(&self, media_type: RequestMediaType) -> Quota {
        match media_type { RequestMediaType::Movie => self.movie, RequestMediaType::Tv => self.tv }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use RequestMediaType::{Movie, Tv};

    /// The numbers in Seerr's `permissions.ts`.
    #[test]
    fn permissions_match_seerrs_bits() {
        let may = |bits, media_type, is_4k| Permissions(bits).can_request(media_type, is_4k);
        for (bits, granted) in [
            (0, [false; 4]), (2, [true; 4]), (32, [true, true, false, false]), (262_144, [true, false, false, false]),
            (524_288, [false, true, false, false]), (1024, [false, false, true, true]), (2048, [false, false, true, false]), (4096, [false, false, false, true]),
        ] {
            assert_eq!([may(bits, Movie, false), may(bits, Tv, false), may(bits, Movie, true), may(bits, Tv, true)], granted, "{bits}");
        }
        let approves = |bits, media_type, is_4k| Permissions(bits).auto_approves(media_type, is_4k);
        for (bits, granted) in [
            (32, [false; 4]), (16, [true; 4]), (128, [true, true, false, false]), (256, [true, false, false, false]), (512, [false, true, false, false]),
            (32_768, [false, false, true, true]), (65_536, [false, false, true, false]), (131_072, [false, false, false, true]),
        ] {
            assert_eq!([approves(bits, Movie, false), approves(bits, Tv, false), approves(bits, Movie, true), approves(bits, Tv, true)], granted, "{bits}");
        }
        assert_eq!([32, 8192, 16, 2].map(|bits| Permissions(bits).can_choose_options()), [false, true, true, true]);
    }
}
