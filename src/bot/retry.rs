//! What to make of an error from Discord, and when to ask again.

use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::http::{HttpError, StatusCode};

/// How long to wait before each new try. About half a minute in all.
const WAITS: [Duration; 7] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
];

/// Repeats a request until it works, Discord clearly says no, or half a minute has gone by.
///
/// Discord may have done what was asked even though its answer never arrived. So this is only for
/// requests that do no harm when they are done twice.
pub(crate) async fn until_clear_answer<T, Fut>(
    request: impl Fn() -> Fut,
) -> Result<T, serenity::Error>
where
    Fut: Future<Output = Result<T, serenity::Error>>,
{
    ask_again_after(&WAITS, request).await
}

async fn ask_again_after<T, Fut>(
    waits: &[Duration],
    request: impl Fn() -> Fut,
) -> Result<T, serenity::Error>
where
    Fut: Future<Output = Result<T, serenity::Error>>,
{
    for wait in waits {
        match request().await {
            Err(err) if is_unclear(&err) => tokio::time::sleep(*wait).await,
            answer => return answer,
        }
    }
    request().await
}

/// Whether Discord may have done what was asked all the same, because the connection dropped or
/// Discord had a problem of its own.
pub(crate) fn is_unclear(err: &serenity::Error) -> bool {
    match err {
        serenity::Error::Http(HttpError::Request(_)) => true,
        serenity::Error::Http(err) => err
            .status_code()
            .is_some_and(|status| status.is_server_error()),
        _ => false,
    }
}

/// Whether Discord says that what was asked for doesn't exist.
pub(crate) fn is_not_found(err: &serenity::Error) -> bool {
    matches!(err, serenity::Error::Http(err) if err.status_code() == Some(StatusCode::NOT_FOUND))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    const NO_WAIT: [Duration; 3] = [Duration::ZERO; 3];

    /// What the library returns when nothing is listening at the other end.
    async fn connection_error() -> serenity::Error {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let err = client.get("http://127.0.0.1:1/").send().await.unwrap_err();
        serenity::Error::from(err)
    }

    #[tokio::test]
    async fn it_asks_again_only_while_the_answer_is_unclear() {
        let asked = Cell::new(0);
        let answer = ask_again_after(&NO_WAIT, || async {
            asked.set(asked.get() + 1);
            match asked.get() {
                1 | 2 => Err(connection_error().await),
                _ => Ok("here"),
            }
        })
        .await;
        assert_eq!(answer.unwrap(), "here");
        assert_eq!(asked.get(), 3);

        asked.set(0);
        let answer: Result<(), _> = ask_again_after(&NO_WAIT, || async {
            asked.set(asked.get() + 1);
            Err(serenity::Error::Model(serenity::ModelError::GuildNotFound))
        })
        .await;
        assert!(!is_unclear(&answer.unwrap_err()));
        assert_eq!(asked.get(), 1);
    }

    #[tokio::test]
    async fn it_gives_up_after_the_last_wait() {
        let asked = Cell::new(0);
        let answer: Result<(), _> = ask_again_after(&NO_WAIT, || async {
            asked.set(asked.get() + 1);
            Err(connection_error().await)
        })
        .await;
        assert!(is_unclear(&answer.unwrap_err()));
        assert_eq!(asked.get(), NO_WAIT.len() + 1);
        assert_eq!(WAITS.iter().sum::<Duration>().as_secs(), 31);
    }
}
