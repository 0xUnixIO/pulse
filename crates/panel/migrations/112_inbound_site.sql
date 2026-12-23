-- Tsubasa 入站的伪装网站：客户端装成浏览器用 QUIC 访问它，节点把认不出的来客转给它。空表示不伪装。
ALTER TABLE inbounds ADD COLUMN site text NOT NULL DEFAULT '';
