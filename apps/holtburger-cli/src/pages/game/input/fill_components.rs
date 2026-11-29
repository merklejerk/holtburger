//! TUI-local grammar for the component restocking command.

use holtburger_content::spells::SpellComponentCategory;
use holtburger_core::client::vendor_transaction::VendorFillOptions;

pub(super) const FILL_COMPONENTS_USAGE: &str =
    "Usage: /fillcomps [category] [pyreal budget] or /fillcomps clear.";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum FillComponentsCommand {
    Fill(VendorFillOptions),
    Clear,
}

pub(super) fn parse_fill_components(
    text: &str,
) -> Result<Option<FillComponentsCommand>, &'static str> {
    let text = text.to_ascii_lowercase();
    let mut tokens = text.split_whitespace();
    if !matches!(tokens.next(), Some("/fillcomps" | "@fillcomps")) {
        return Ok(None);
    }

    let first = tokens.next();
    let second = tokens.next();
    if tokens.next().is_some() {
        return Err(FILL_COMPONENTS_USAGE);
    }

    let (category, budget) = match (first, second) {
        (None, None) => (None, None),
        (Some("clear"), None) => return Ok(Some(FillComponentsCommand::Clear)),
        (Some(first), second) => match category(first) {
            Some(category) => (Some(category), second),
            None if second.is_none() => (None, Some(first)),
            None => return Err(FILL_COMPONENTS_USAGE),
        },
        (None, Some(_)) => unreachable!("a second token requires a first token"),
    };
    let budget = budget
        .map(|value| {
            if !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(FILL_COMPONENTS_USAGE);
            }
            value
                .parse::<u32>()
                .ok()
                .filter(|&budget| budget != 0)
                .ok_or("The Fill Components budget must be a positive pyreal amount.")
        })
        .transpose()?;
    Ok(Some(FillComponentsCommand::Fill(VendorFillOptions {
        category,
        budget,
    })))
}

fn category(token: &str) -> Option<SpellComponentCategory> {
    use SpellComponentCategory::*;
    Some(match token {
        "scarab" | "scarabs" => Scarab,
        "herb" | "herbs" => Herb,
        "powder" | "powders" | "powderedgem" | "powderedgems" => Powder,
        "potion" | "potions" | "alchemicalsubstance" | "alchemicalsubstances" => Potion,
        "talisman" | "talismans" => Talisman,
        "taper" | "tapers" => Taper,
        "pea" | "peas" => Pea,
        _ => return None,
    })
}

impl super::GameState {
    pub(super) fn handle_fill_components_command(
        &mut self,
        text: &str,
    ) -> Option<crate::types::UpdateResult> {
        use crate::types::ChatMessageTags;

        let command = match parse_fill_components(text) {
            Ok(None) => return None,
            Ok(Some(command)) => Ok(command),
            Err(error) => Err(error),
        };
        let mut result = self.finish_input_command_submission(text).with_redraw(true);
        match command.and_then(|command| {
            let character = self
                .data
                .player_guid
                .ok_or("Component targets require an active character.")?;
            match command {
                FillComponentsCommand::Clear => Ok(self.request_component_clear(character)),
                FillComponentsCommand::Fill(options) => {
                    self.request_component_fill(character, options)
                }
            }
        }) {
            Ok(request) => result.component_requests.push(request),
            Err(error) => self.chat.log(ChatMessageTags::error(), error.into()),
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_clear_locally_without_an_open_vendor() {
        use crate::component_restock::ComponentRequest;
        use holtburger_common::Guid;

        let character = Guid(1);
        let mut state = super::super::GameState::new(character, "Player".into(), "Dereth".into());
        let result = state.handle_prefixed_command("@FillComps clear");
        assert!(result.commands.is_empty());
        assert!(matches!(
            result.component_requests.as_slice(),
            [ComponentRequest::Clear { character: target }] if *target == character
        ));
        let failed = state.handle_prefixed_command("/fillcomps");
        assert!(failed.commands.is_empty());
        assert!(failed.component_requests.is_empty());
    }

    #[test]
    fn accepts_the_h3d_command_forms() {
        for (text, category, budget) in [
            ("/fillcomps", None, None),
            (
                "@FillComps Scarabs",
                Some(SpellComponentCategory::Scarab),
                None,
            ),
            ("/fillcomps 450", None, Some(450)),
            (
                "/fillcomps powderedgems 25",
                Some(SpellComponentCategory::Powder),
                Some(25),
            ),
        ] {
            assert_eq!(
                parse_fill_components(text),
                Ok(Some(FillComponentsCommand::Fill(VendorFillOptions {
                    category,
                    budget
                })))
            );
        }
        assert_eq!(
            parse_fill_components("/fillcomps clear"),
            Ok(Some(FillComponentsCommand::Clear))
        );
        assert_eq!(parse_fill_components("/fillcompsother"), Ok(None));
        for text in [
            "/fillcomps unknown",
            "/fillcomps tapers 0",
            "/fillcomps 10 tapers",
            "/fillcomps clear 50",
            "/fillcomps tapers 4294967296",
        ] {
            assert!(parse_fill_components(text).is_err());
        }
    }
}
