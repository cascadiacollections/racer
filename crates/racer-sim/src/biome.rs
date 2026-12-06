//! Biomes: what a track looks like, never how it drives. DESIGN §5.1.
//!
//! A biome picks the scenery a track is painted with (its sixteen colours,
//! its skyline, its roadside things). It lives in the sim crate only
//! because a [`crate::layout::Layout`] carries one; nothing the sim
//! computes reads it. It is not part of a track, its digest, a layout's
//! digest or a proof stamp, and no state hash, replay or golden run sees
//! it, so choosing or changing a biome never needs a `SIM_EPOCH` bump.
//!
//! **Generated tracks** take theirs from the track index alone
//! ([`Biome::of_track`]): a run is a day on the road, from a morning
//! meadow to a city at night, so the five tracks of every run look
//! distinct and DEMO shows those five. Both branches of a fork share the
//! index's biome. Four more are places, chosen on the title, in the editor
//! and on a layout: Las Vegas first, then Kyoto, Santorini and Paris. A
//! generated run does not use them, so an existing run is painted as it
//! always was.
//! **Layouts** carry theirs ([`Biome::code`] in the share code; a fork
//! takes its track's).

/// The scenery a track is painted with.
///
/// Discriminants are the layout-code field. They are append-only: a code
/// written for one biome must keep reading as that biome.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Biome {
    /// Green hills and trees under a morning sky: the original look.
    #[default]
    Meadow = 0,
    /// A sea horizon, sand verges and palms at midday.
    Coast = 1,
    /// Snowy peaks, pines and white verges.
    Alpine = 2,
    /// Mesas and cacti under an orange and purple dusk.
    Desert = 3,
    /// A skyline of lit windows, stars and street lights.
    Night = 4,
    /// The Strip at night: neon towers, a pyramid mass, desert mountains.
    /// Shapes only, no names and no marks.
    Vegas = 5,
    /// Torii, a pagoda and wooded hills.
    Kyoto = 6,
    /// White steps, a blue dome and the caldera sea.
    Santorini = 7,
    /// Mansard roofs and an iron lattice at dusk.
    Paris = 8,
}

impl Biome {
    /// The five a generated run shows, in order. A day on the road.
    pub const RUN: [Biome; 5] = [
        Biome::Meadow,
        Biome::Coast,
        Biome::Alpine,
        Biome::Desert,
        Biome::Night,
    ];

    /// Every biome. [`Biome::RUN`] first, then the ones a layout or the
    /// title chooses beyond a generated run.
    pub const ALL: [Biome; 9] = [
        Biome::Meadow,
        Biome::Coast,
        Biome::Alpine,
        Biome::Desert,
        Biome::Night,
        Biome::Vegas,
        Biome::Kyoto,
        Biome::Santorini,
        Biome::Paris,
    ];

    /// The biome of generated track `index` of any run: [`Biome::RUN`] in
    /// order, from the first track (wrapping, should a run ever be longer).
    /// A function of the index only: no RNG is drawn, so generation is
    /// untouched, and both roads of a fork share it. Indices `0..5` are the
    /// original five, whatever else [`Biome::ALL`] holds.
    pub fn of_track(index: u32) -> Biome {
        Biome::RUN[index as usize % Biome::RUN.len()]
    }

    /// Its name, as the title and the fork cards print it.
    pub fn name(self) -> &'static str {
        match self {
            Biome::Meadow => "MEADOW",
            Biome::Coast => "COAST",
            Biome::Alpine => "ALPINE",
            Biome::Desert => "DESERT DUSK",
            Biome::Night => "NIGHT CITY",
            Biome::Vegas => "LAS VEGAS",
            Biome::Kyoto => "KYOTO",
            Biome::Santorini => "SANTORINI",
            Biome::Paris => "PARIS",
        }
    }

    /// Its number in a layout code.
    pub fn code(self) -> u8 {
        self as u8
    }

    /// The biome numbered `c` in a layout code, if any.
    pub fn from_code(c: u8) -> Option<Biome> {
        Biome::ALL.get(c as usize).copied()
    }

    /// The next biome, wrapping: the editor's BIOME item and the title.
    pub fn next(self) -> Biome {
        Biome::ALL[(self as usize + 1) % Biome::ALL.len()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_shows_the_original_five_from_the_meadow() {
        let run: Vec<Biome> = (0..crate::gen::difficulty::TRACKS)
            .map(Biome::of_track)
            .collect();
        assert_eq!(run, Biome::RUN);
        assert_eq!(&Biome::ALL[..Biome::RUN.len()], &Biome::RUN);
        assert_eq!(Biome::of_track(0), Biome::Meadow);
        assert_eq!(Biome::of_track(4), Biome::Night);
        // A sixth track, were a run ever that long, is a meadow again:
        // the extra biomes are not part of the generated day.
        assert_eq!(Biome::of_track(5), Biome::Meadow);
        assert_eq!(Biome::default(), Biome::Meadow);
        assert!(Biome::RUN.len() < Biome::ALL.len());
    }

    #[test]
    fn codes_and_names_round_trip() {
        for b in Biome::ALL {
            assert_eq!(Biome::from_code(b.code()), Some(b));
            assert!(!b.name().is_empty());
            assert!(b.name().len() <= 16, "{}", b.name());
        }
        assert_eq!(Biome::from_code(9), None);
        assert_eq!(Biome::from_code(255), None);
        let mut b = Biome::Meadow;
        for _ in 0..Biome::ALL.len() {
            b = b.next();
        }
        assert_eq!(b, Biome::Meadow);
        assert_eq!(Biome::Night.next(), Biome::Vegas);
        assert_eq!(Biome::Paris.next(), Biome::Meadow);
    }
}
