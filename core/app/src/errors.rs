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
            None => format!("{e:#}"),
        },
    }
}
