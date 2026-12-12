use laravel::db::{Transaction, col};

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("payglocal_payments", |table| {
            table.id();
            table.integer("order_id").unique();
            table.foreign(["order_id"]).references("orders", ["id"]).cascade_on_delete();
            table.string("reference").length(64).unique();
            table.string("amount").length(32);
            table.string("currency").length(8);
            table.string("state").length(16).default("awaiting");
            table.big_integer("current_attempt_id").nullable();
            table.big_integer("paid_attempt_id").nullable().unique();
            table.timestamp("paid_at").nullable();
            table.timestamps();
            table.check("payglocal_payments_state_check", col("state").is_in(["awaiting", "paid"]));
        })
        .await?;

    tx.schema()
        .create("payglocal_attempts", |table| {
            table.id();
            table.foreign_id("payment_id").references("payglocal_payments").cascade_on_delete();
            table.integer("order_id").index();
            table.integer("number");
            table.string("merchant_txn_id").length(64).unique();
            table.string("gid").length(100).nullable().unique();
            table.string("status").length(32);
            table.text("redirect_url").nullable();
            table.text("status_url").nullable();
            table.timestamp("status_at").nullable();
            table.timestamps();
            table.unique(["payment_id", "number"]);
            table.check(
                "payglocal_attempts_status_check",
                col("status").is_in([
                    "sending",
                    "uncertain",
                    "failed",
                    "initiated",
                    "INPROGRESS",
                    "SENT_FOR_CAPTURE",
                    "ABANDONED",
                    "ISSUER_DECLINE",
                    "CUSTOMER_CANCELLED",
                    "AUTHENTICATION_TIMEOUT",
                    "GENERAL_DECLINE",
                    "REQUEST_ERROR",
                    "SYSTEM_ERROR",
                ]),
            );
        })
        .await?;

    tx.schema()
        .create("payglocal_events", |table| {
            table.id();
            table.string("kind").length(16);
            table.big_integer("attempt_id").nullable().index();
            table.integer("order_id").nullable().index();
            table.string("merchant_txn_id").length(64).nullable();
            table.string("gid").length(100).nullable();
            table.string("status").length(32).nullable();
            table.string("outcome").length(40);
            table.timestamps();
        })
        .await
}
