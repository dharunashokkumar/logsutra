//! Component kit: one file per component. Phase 0 has only what the placeholder pages need; V1 builds the rest.

mod card;
mod error_box;
mod kpi;
mod loaded;
mod table;
mod title;

pub use card::Card;
pub use error_box::ErrorBox;
pub use kpi::Kpi;
pub use loaded::loaded;
pub use table::Table;
pub use title::Title;
