-- 机器的价格：金额按分存，带币种和付款周期（月数）。数据原先放在 sentinode 里。
ALTER TABLE nodes
    ADD COLUMN price_cents integer CHECK (price_cents >= 0),
    ADD COLUMN price_currency text NOT NULL DEFAULT 'USD' CHECK (price_currency ~ '^[A-Z]{3}$'),
    ADD COLUMN price_period_months integer NOT NULL DEFAULT 1 CHECK (price_period_months BETWEEN 1 AND 120);
