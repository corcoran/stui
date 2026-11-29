//! Backoff between reconnect attempts while Syncthing is unreachable

use crate::model::syncthing::ConnectionState;
use std::time::Duration;

/// Wait before the first attempt after the connection is lost
pub const FIRST_RETRY_DELAY: Duration = Duration::from_secs(5);
/// Longest wait between attempts
pub const MAX_RETRY_DELAY: Duration = Duration::from_secs(60);

/// The state to show for an attempt made now, after waiting `delay`, and the wait before the
/// next attempt. `None` while connected.
pub fn next_attempt(
    state: &ConnectionState,
    delay: Duration,
) -> Option<(ConnectionState, Duration)> {
    let next_delay = (delay * 2).min(MAX_RETRY_DELAY);
    let next_retry_secs = next_delay.as_secs();
    let state = match state {
        ConnectionState::Connected => return None,
        ConnectionState::Disconnected { message, .. } => ConnectionState::Connecting {
            attempt: 1,
            last_error: Some(message.clone()),
            next_retry_secs,
        },
        ConnectionState::Connecting {
            attempt,
            last_error,
            ..
        } => ConnectionState::Connecting {
            attempt: attempt + 1,
            last_error: last_error.clone(),
            next_retry_secs,
        },
    };
    Some((state, next_delay))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::errors::ErrorType;

    fn connecting(attempt: u32, last_error: Option<&str>, next_retry_secs: u64) -> ConnectionState {
        ConnectionState::Connecting {
            attempt,
            last_error: last_error.map(str::to_string),
            next_retry_secs,
        }
    }

    #[test]
    fn test_first_attempt_after_disconnect_keeps_its_message() {
        let state = ConnectionState::Disconnected {
            error_type: ErrorType::NetworkError,
            message: "Connection refused".to_string(),
        };

        assert_eq!(
            next_attempt(&state, Duration::from_secs(5)),
            Some((
                connecting(1, Some("Connection refused"), 10),
                Duration::from_secs(10)
            ))
        );
    }

    #[test]
    fn test_later_attempt_counts_up_and_keeps_last_error() {
        let state = connecting(3, Some("Connection refused"), 20);

        assert_eq!(
            next_attempt(&state, Duration::from_secs(20)),
            Some((
                connecting(4, Some("Connection refused"), 40),
                Duration::from_secs(40)
            ))
        );
    }

    #[test]
    fn test_delay_doubles_up_to_a_minute() {
        let mut state = connecting(0, None, 0);
        let mut delay = FIRST_RETRY_DELAY;
        let mut delays = Vec::new();
        for _ in 0..5 {
            (state, delay) = next_attempt(&state, delay).unwrap();
            delays.push(delay.as_secs());
        }

        assert_eq!(delays, vec![10, 20, 40, 60, 60]);
        assert_eq!(state, connecting(5, None, 60));
    }

    #[test]
    fn test_connected_makes_no_attempt() {
        assert_eq!(
            next_attempt(&ConnectionState::Connected, Duration::from_secs(40)),
            None
        );
    }
}
