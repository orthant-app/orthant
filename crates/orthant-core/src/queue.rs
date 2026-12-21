//! Window commands carry their own press time and wait for a fresh capture.

use crate::commands::CommandRef;
use std::collections::VecDeque;
use std::time::Instant;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueuedCommand {
    Summon {
        pressed: Option<Instant>,
        from_tray: bool,
    },
    Direct {
        command: CommandRef,
    },
}

#[derive(Default)]
pub struct CommandQueue(VecDeque<QueuedCommand>);

impl CommandQueue {
    pub fn push(&mut self, command: QueuedCommand) {
        self.0.push_back(command);
    }

    pub fn pop(&mut self) -> Option<QueuedCommand> {
        self.0.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn preserves_duplicate_commands_and_each_summons_original_press() {
        let now = Instant::now();
        let commands = [
            QueuedCommand::Summon {
                pressed: Some(now),
                from_tray: false,
            },
            QueuedCommand::Direct {
                command: CommandRef::Custom("third".into()),
            },
            QueuedCommand::Direct {
                command: CommandRef::Custom("third".into()),
            },
            QueuedCommand::Summon {
                pressed: None,
                from_tray: true,
            },
            QueuedCommand::Summon {
                pressed: Some(now + Duration::from_secs(2)),
                from_tray: false,
            },
        ];
        let mut queue = CommandQueue::default();
        for command in &commands {
            queue.push(command.clone());
        }
        for command in commands {
            assert_eq!(queue.pop(), Some(command));
        }
        assert_eq!(queue.pop(), None);
    }
}
