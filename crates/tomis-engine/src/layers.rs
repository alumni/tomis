//! How an image was built, step by step.

use bollard::models::ImageHistoryResponseItem;

/// A step of the build. Many only change settings and add no files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    /// As in the Dockerfile, as far as the engine still knows.
    pub instruction: String,
    /// The build arguments a command ran with, such as `VERSION=2`.
    pub arguments: String,
    /// How much its files take up.
    pub size: u64,
    /// In seconds since 1970. It's 0 if nobody wrote it down.
    pub created: i64,
}

impl From<ImageHistoryResponseItem> for Layer {
    fn from(item: ImageHistoryResponseItem) -> Self {
        let (instruction, arguments) = instruction(&item.created_by);
        Self {
            // An image that was imported has only a comment.
            instruction: if instruction.is_empty() {
                item.comment
            } else {
                instruction
            },
            arguments,
            size: item.size.try_into().unwrap_or_default(),
            created: item.created.max(0),
        }
    }
}

/// Takes off what builders put around an instruction, and separates the build
/// arguments. What isn't known stays as it is.
fn instruction(recorded: &str) -> (String, String) {
    const SHELL: &str = "/bin/sh -c ";
    let text = recorded.trim();
    let text = text.strip_suffix("# buildkit").unwrap_or(text).trim_end();
    // Only BuildKit writes down that it's a RUN.
    let command = text.strip_prefix("RUN ").unwrap_or(text);
    // `|2 A=1 B=2 /bin/sh -c …` has two arguments.
    let (arguments, command) = command
        .strip_prefix('|')
        .and_then(|rest| rest.split_once(' '))
        .filter(|(count, _)| count.parse::<u32>().is_ok())
        .and_then(|(_, rest)| rest.split_once(SHELL))
        .map_or(("", command.strip_prefix(SHELL)), |(arguments, command)| {
            (arguments.trim_end(), Some(command))
        });
    let instruction = match command {
        None => text.to_owned(),
        Some(command) => match command.strip_prefix("#(nop)") {
            Some(instruction) => instruction.trim_start().to_owned(),
            None => format!("RUN {command}"),
        },
    };
    (instruction, arguments.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_read_as_in_the_dockerfile() {
        for (recorded, expected) in [
            // BuildKit
            (r#"CMD ["node"]"#, r#"CMD ["node"]"#),
            ("COPY a /b # buildkit", "COPY a /b"),
            ("RUN /bin/sh -c apk add curl # buildkit", "RUN apk add curl"),
            // Docker's older builder, and Podman's
            (r#"/bin/sh -c #(nop)  CMD ["sh"]"#, r#"CMD ["sh"]"#),
            (
                "/bin/sh -c #(nop) COPY file:2c80 in /srv/      ",
                "COPY file:2c80 in /srv/",
            ),
            ("/bin/sh -c set -eu;     echo a", "RUN set -eu;     echo a"),
            // Neither
            ("/bin/sh", "/bin/sh"),
            ("# debian.sh --arch 'amd64'", "# debian.sh --arch 'amd64'"),
            (
                "RUN /bin/bash -o pipefail -c true # buildkit",
                "RUN /bin/bash -o pipefail -c true",
            ),
        ] {
            assert_eq!(
                instruction(recorded),
                (expected.to_owned(), String::new()),
                "{recorded}"
            );
        }
    }

    #[test]
    fn build_arguments_are_kept_apart() {
        for recorded in [
            "RUN |2 A=1 B=two words /bin/sh -c echo $A # buildkit",
            "|2 A=1 B=two words /bin/sh -c echo $A",
        ] {
            assert_eq!(
                instruction(recorded),
                ("RUN echo $A".to_owned(), "A=1 B=two words".to_owned())
            );
        }
        // With another shell it isn't clear where the last one ends.
        let other = "RUN |1 A=1 /bin/bash -c true";
        assert_eq!(instruction(other), (other.to_owned(), String::new()));
    }

    #[test]
    fn a_step_without_an_instruction_shows_its_comment() {
        let layer = Layer::from(ImageHistoryResponseItem {
            comment: "Imported from -".to_owned(),
            created: -62_135_596_800,
            size: -1,
            ..Default::default()
        });
        assert_eq!(layer.instruction, "Imported from -");
        assert_eq!((layer.created, layer.size), (0, 0));
    }
}
