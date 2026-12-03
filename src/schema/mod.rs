pub mod builder;
pub mod context;
pub mod resolvers;
pub mod scalars;
pub mod subscription;
pub mod telemetry;

pub use builder::{build_schema, build_schema_with};
pub use context::SchemaContext;

pub type DynamicSchema = async_graphql::dynamic::Schema;

#[cfg(test)]
mod tests;
