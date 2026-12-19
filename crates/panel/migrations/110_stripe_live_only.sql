-- Stripe 只用正式环境：去掉套餐的"测试/正式"区分、测试密钥和环境开关。
-- 测试套餐本来就买不了；先下架，去掉 mode 列后它们也不会变成可购买。
UPDATE plans SET enabled = 0 WHERE COALESCE(mode, '') <> 'live';
ALTER TABLE plans DROP COLUMN mode;
DELETE FROM settings WHERE key IN ('stripe_mode', 'stripe_test_secret_key', 'stripe_test_webhook_secret');
