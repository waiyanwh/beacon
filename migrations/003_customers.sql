-- Customers (brands) group channels so one person can run several brands
-- side by side. A channel belongs to at most one customer.
CREATE TABLE customers (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE COLLATE NOCASE,
  created_at INTEGER NOT NULL
);
ALTER TABLE accounts ADD COLUMN customer_id INTEGER REFERENCES customers(id) ON DELETE SET NULL;
CREATE INDEX accounts_customer ON accounts(customer_id);
