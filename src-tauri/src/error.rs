//! Errors. The `Display` text is shown to the user, so it is in Spanish and says what to do.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("No encontré Lunar Client en esta PC. Instalalo y abrilo una vez.")]
    LunarNotFound,

    #[error("Lunar no tiene cuentas guardadas. Abrí Lunar Client e iniciá sesión una vez.")]
    NoAccount,

    #[error(
        "La sesión de {0} venció. Abrí el launcher de Lunar (puede quedar minimizado) y volvé a intentar: el juego renueva la sesión a través de él."
    )]
    SessionExpired(String),

    #[error(
        "La sesión de {0} venció. Abrí Lunar Client, elegí esa cuenta una vez para renovarla y volvé a abrir la instancia."
    )]
    AccountExpired(String),

    #[error(
        "Faltan archivos de la versión {version} ({missing}). Abrí esa versión una vez desde Lunar Client para que los descargue."
    )]
    MissingFiles { version: String, missing: String },

    #[error("Versión desconocida: {0}.")]
    UnknownVersion(String),

    #[error(
        "No pude obtener los datos de la versión {0} y no hay una copia guardada. Revisá la conexión."
    )]
    MetaUnavailable(String),

    #[error("No existe la instancia {0}.")]
    UnknownInstance(String),

    #[error("{0}")]
    Invalid(String),

    #[error("Error de archivos: {0}")]
    Io(#[from] std::io::Error),

    #[error("Error leyendo datos: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Error de red: {0}")]
    Http(#[from] reqwest::Error),

    #[error("Error abriendo un zip: {0}")]
    Zip(#[from] zip::result::ZipError),
}

pub type Result<T> = std::result::Result<T, Error>;

// Tauri commands return errors to the UI as their message.
impl serde::Serialize for Error {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}
