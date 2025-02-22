# 整体架构思考

以grpc驱动，收集所有pumpfun的交易信息进行分析

首先更新所有代币对应的balances

分析过程中有4种情况：
    1. buy => 更新token info
    2. sell => 更新token info
    3. create => 更新并新建token info
    4. complete => 删除token info

分析完毕后，如果当前购买的代币的价格出现了更新，则通过通道传递；同时，某个代币触发了购买条件，则返回购买所需数据

判断代币是否被购买过，是否存在token info中

开一个新的线程进行买入卖出操作

    1. 根据token info的信息，进行买入

    2. 实时监控token info的信息，并分析是否需要卖出

    3. 到达时间阈值或卖出条件，进行卖出


