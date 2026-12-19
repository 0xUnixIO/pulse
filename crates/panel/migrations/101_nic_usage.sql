-- 网卡层实测流量，按天、节点汇总。只记录，不参与计费。
-- 节点按每条连接从内核读出实际收发的字节（含 TCP/IP 包头、重传、握手和客户端一侧的加密封装），UDP 按包长加包头。
CREATE TABLE IF NOT EXISTS nic_daily_usage (
    date text NOT NULL,
    node_id text NOT NULL,
    -- user：用户在这台机器上的连接；line：中转线路（中转认不出用户）；other：不属于任何用户或线路（探测、反代面板等）；
    -- relay：线路字节入账时按落地上这条线路下各用户的实测量分给用户的份额（node_id 是中转节点，和 line 行不重复计入节点合计）；
    -- listener：只记 payload_bytes（中转线路按监听端口计的代理数据），和同一窗口的实测比较用
    kind text NOT NULL,
    -- user、relay 时是用户 id，line 时是中转入站标签，other 为空
    subject text NOT NULL DEFAULT '',
    -- user 时是账号所在的入站标签；经中转的用户这里是中转入站的标签，用来把中转那一跳分摊给用户
    inbound text NOT NULL DEFAULT '',
    rx_bytes bigint NOT NULL DEFAULT 0,
    tx_bytes bigint NOT NULL DEFAULT 0,
    -- 同一时间窗口里代理传送的数据（不乘系数、不乘倍率），现行估算 = 它 × 2.2
    payload_bytes bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (date, node_id, kind, subject, inbound)
);
