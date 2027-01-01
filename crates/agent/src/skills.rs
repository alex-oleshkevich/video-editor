use anyhow::{Context, Result};
use schemars::JsonSchema;
use serde::Deserialize;

type Files = (&'static str, &'static [(&'static str, &'static str)]);

macro_rules! skill {
    ($skill:literal $(, $folder:literal / $name:literal)*) => {
        (
            include_str!(concat!("../skills/", $skill, "/SKILL.md")),
            &[$((
                $name,
                include_str!(concat!("../skills/", $skill, "/", $folder, "/", $name, ".md")),
            )),*],
        )
    };
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
enum Skill {
    EditingMontage,
    TitleKineticTypography,
    SoundDesignFoley,
    MusicSupervisionScoring,
    ColorGradingFinishing,
    ViralHooks,
    TalkingHeadGuide,
    CaptionWriter,
    HumanizerRu,
}

impl Skill {
    fn files(self) -> Files {
        match self {
            Self::EditingMontage => skill!("editing-montage"),
            Self::TitleKineticTypography => skill!("title-kinetic-typography"),
            Self::SoundDesignFoley => skill!("sound-design-foley"),
            Self::MusicSupervisionScoring => skill!("music-supervision-scoring"),
            Self::ColorGradingFinishing => skill!("color-grading-finishing"),
            Self::ViralHooks => skill!(
                "viral-hooks",
                "references" / "hook-anti-patterns",
                "references" / "hook-archetypes",
                "references" / "hook-by-platform",
                "references" / "hook-tactics",
                "references" / "three-layer-hook",
                "assets" / "hook-batch-template",
                "assets" / "hook-checklist",
                "assets" / "three-layer-worksheet"
            ),
            Self::TalkingHeadGuide => skill!(
                "talking-head-guide",
                "references" / "audio-and-music",
                "references" / "b-roll",
                "references" / "captions",
                "references" / "motion-graphics",
                "references" / "other-a-roll-editing-scenarios"
            ),
            Self::CaptionWriter => skill!(
                "caption-writer",
                "references" / "examples",
                "references" / "first-line",
                "references" / "formats",
                "references" / "frameworks",
                "references" / "platforms"
            ),
            Self::HumanizerRu => skill!(
                "humanizer-ru",
                "references" / "argument",
                "references" / "audit",
                "references" / "chat-wrapper"
            ),
        }
    }
}

/// A request for a skill built into the app.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenSkill {
    skill: Skill,
    #[schemars(description = "A file the skill points to, without its folder and .md")]
    reference: Option<String>,
}

impl OpenSkill {
    pub fn text(&self) -> Result<&'static str> {
        let (main, references) = self.skill.files();
        let Some(wanted) = &self.reference else {
            return Ok(main);
        };

        references
            .iter()
            .find(|(name, _)| name == wanted)
            .map(|(_, text)| *text)
            .with_context(|| {
                let names: Vec<_> = references.iter().map(|(name, _)| *name).collect();
                format!(
                    "No such file. This skill has these files: [{}]",
                    names.join(", ")
                )
            })
    }
}
