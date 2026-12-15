//! What an error means to the user, and whether trying again can help.
use crate::HostTermination;

/// Errors after which resuming the session cannot help: the host refused it or ended the stream.
pub fn terminal_resume_error(e: &anyhow::Error) -> bool {
    e.downcast_ref::<rustylight_host::HostError>().is_some()
        || e.downcast_ref::<HostTermination>().is_some()
}

pub fn user_error(e: &anyhow::Error) -> String {
    use rustylight_host::HostError::*;
    match e.downcast_ref::<rustylight_host::HostError>() {
        Some(Unpaired)=>"Требуется сопряжение. Откройте компьютер и подтвердите PIN.".into(),
        Some(Revoked)=>"Доступ отозван. Заново выполните сопряжение в панели хоста.".into(),
        Some(Busy)=>"Компьютер занят другим сеансом. Завершите его на устройстве владельца.".into(),
        Some(Expired)=>"Предыдущий сеанс истёк. Откройте приложение из каталога.".into(),
        Some(CertificateChanged)=>"Сертификат хоста изменился. Проверьте компьютер и явно удалите старую привязку для повторного сопряжения.".into(),
        Some(PairingProof)=>"Не удалось подтвердить сопряжение. Проверьте PIN и выбранный компьютер.".into(),
        Some(CaptureUnavailable)=>"Хост не смог запустить захват экрана или кодировщик. Проверьте активный дисплей и журнал хоста.".into(),
        None => match e.downcast_ref::<HostTermination>() {
            Some(HostTermination::Graceful) => "Приложение на компьютере завершено.".into(),
            Some(HostTermination::BeforeFirstFrame) => {
                "Компьютер завершил поток до первого кадра. Проверьте приложение и журнал хоста.".into()
            }
            Some(HostTermination::ProtectedContent) => {
                "Компьютер остановил поток: на экране защищённое содержимое.".into()
            }
            Some(HostTermination::FrameConversion) => {
                "Компьютер не смог подготовить кадр для кодировщика. Проверьте журнал хоста.".into()
            }
            Some(HostTermination::Other(code)) => {
                format!("Компьютер завершил поток (код 0x{code:08x}).")
            }
            None => network_error(e).unwrap_or_else(|| format!("{e:#}")),
        },
    }
}

/// A failed connection, with what it means in place of the system's own words for it:
/// those come in the system's language and end in an error code. What stands above the
/// failed call stays, because it names the computer and the port.
fn network_error(e: &anyhow::Error) -> Option<String> {
    let mut said = Vec::new();
    for cause in e.chain() {
        let reason = cause
            .downcast_ref::<std::io::Error>()
            .and_then(|error| network_reason(error.kind()));
        if let Some(reason) = reason {
            said.push(reason.to_owned());
            return Some(said.join(": "));
        }
        said.push(cause.to_string());
    }
    None
}

/// `ConnectionAborted` is not here: a request the user abandoned ends with it.
fn network_reason(kind: std::io::ErrorKind) -> Option<&'static str> {
    use std::io::ErrorKind::*;
    Some(match kind {
        TimedOut | WouldBlock => {
            "Компьютер не ответил. Он выключен, спит, или соединение закрывает брандмауэр"
        }
        ConnectionRefused => {
            "Компьютер отклонил соединение. Rustyshine на нём не запущен или слушает другой порт"
        }
        HostUnreachable | NetworkUnreachable | NetworkDown | AddrNotAvailable => {
            "До компьютера нет маршрута. Устройства должны быть в одной сети или в одном VPN"
        }
        ConnectionReset | BrokenPipe | UnexpectedEof => "Соединение с компьютером оборвалось",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    use std::io::{Error, ErrorKind};

    fn failed(kind: ErrorKind) -> anyhow::Error {
        // What Windows says about it, in the language of the system.
        let system = Error::new(
            kind,
            "Попытка установить соединение была безуспешной. (os error 10060)",
        );
        Err::<(), _>(system)
            .context("Компьютер 192.168.1.5:47989 недоступен. Проверьте адрес, VPN и доступ к порту 47984")
            .context("Запуск приложения по HTTPS")
            .unwrap_err()
    }

    #[test]
    fn a_failed_connection_is_explained_without_the_system_error() {
        let said = user_error(&failed(ErrorKind::TimedOut));
        assert_eq!(
            said,
            "Запуск приложения по HTTPS: Компьютер 192.168.1.5:47989 недоступен. Проверьте адрес, VPN и доступ к порту 47984: Компьютер не ответил. Он выключен, спит, или соединение закрывает брандмауэр"
        );
        assert!(user_error(&failed(ErrorKind::ConnectionRefused)).ends_with("слушает другой порт"));
        assert!(user_error(&failed(ErrorKind::HostUnreachable)).ends_with("в одном VPN"));
        assert!(user_error(&failed(ErrorKind::ConnectionReset)).ends_with("оборвалось"));
    }

    #[test]
    fn what_the_client_cannot_explain_keeps_its_own_words() {
        // A request the user abandoned, and an error that is no connection failure.
        for kind in [ErrorKind::ConnectionAborted, ErrorKind::InvalidData] {
            assert!(
                user_error(&failed(kind)).ends_with("(os error 10060)"),
                "{kind:?}"
            );
        }
        assert_eq!(
            user_error(&anyhow::anyhow!("Запуск отменён")),
            "Запуск отменён"
        );
        // What the host said comes first, whatever carried it.
        let busy = anyhow::Error::new(rustylight_host::HostError::Busy)
            .context("Запуск приложения по HTTPS");
        assert!(user_error(&busy).starts_with("Компьютер занят другим сеансом"));
    }
}
