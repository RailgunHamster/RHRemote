#pragma once
#include "backend/identitymanager.h"
#include <QSslSocket>
#include <QNetworkProxy>
#include <QJsonDocument>
#include <QJsonObject>
#include <QElapsedTimer>
#include <QUdpSocket>

namespace RhHost {
inline QJsonObject request(const QString& host,const QSslCertificate& pinned,const QString& path,const QJsonObject& body=QJsonObject(),quint16 gameStreamPort=0) {
    if(host.isEmpty() || pinned.isNull()) return {{"ok",false},{"error","缺少主机配对信息"}};
    const int offset=host=="127.77.0.2"?qEnvironmentVariableIntValue("RHREMOTE_TUNNEL_PORT_OFFSET"):0;
    const auto endpointId=qEnvironmentVariable("RHREMOTE_TUNNEL_CLIENT_ID");
    if(!gameStreamPort&&!endpointId.isEmpty()&&path!="/v1/transport/authorize"){
        const auto grant=request(host,pinned,"/v1/transport/authorize",{{"endpointId",endpointId}});
        if(offset>0&&!grant["ok"].toBool())return grant;
    }
    QSslSocket socket;socket.setProxy(QNetworkProxy::NoProxy);socket.setSslConfiguration(IdentityManager::get()->getSslConfig());
    QObject::connect(&socket,&QSslSocket::sslErrors,&socket,[&](const QList<QSslError>& errors){if(socket.peerCertificate()==pinned)socket.ignoreSslErrors(errors);});
    const int port=gameStreamPort ? int(gameStreamPort)+(gameStreamPort==47984 ? offset : 0) : 47995+offset;
    socket.connectToHostEncrypted(host,port);
    if(!socket.waitForEncrypted(2500))return {{"ok",false},{"error","主机辅助服务不可用，请安装或启动 RHRemoteHost"}};
    if(socket.peerCertificate()!=pinned){socket.abort();return {{"ok",false},{"error","主机证书与配对记录不一致"}};}
    const auto payload=body.isEmpty()?QByteArray():QJsonDocument(body).toJson(QJsonDocument::Compact);
    socket.write((payload.isEmpty()?"GET ":"POST ")+path.toUtf8()+" HTTP/1.1\r\nHost: RHRemoteHost\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: "+QByteArray::number(payload.size())+"\r\n\r\n"+payload);
    QByteArray data;
    QElapsedTimer timer;
    timer.start();
    const int readTimeout = gameStreamPort ? 6000 : 15000;
    constexpr qsizetype maxResponseBytes = 131072;
    qsizetype expectedBytes = -1;
    for (;;) {
        const auto remaining = readTimeout - timer.elapsed();
        if (remaining <= 0) break;
        if (!socket.bytesAvailable() && !socket.waitForReadyRead(int(qMin<qint64>(1000, remaining)))) {
            if (socket.state() == QAbstractSocket::UnconnectedState) break;
            continue;
        }
        data += socket.readAll();
        if (data.size() > maxResponseBytes) return {{"ok", false}, {"error", "主机响应过大"}};
        if (gameStreamPort && expectedBytes < 0) {
            const auto headerEnd = data.indexOf("\r\n\r\n");
            if (headerEnd >= 0) {
                for (const auto& header : data.left(headerEnd).toLower().split('\n')) {
                    if (!header.startsWith("content-length:")) continue;
                    bool valid;
                    const auto size = header.mid(sizeof("content-length:") - 1).trimmed().toLongLong(&valid);
                    if (valid && size >= 0 && size <= maxResponseBytes - headerEnd - 4) {
                        expectedBytes = headerEnd + 4 + size;
                    }
                    break;
                }
            }
        }
        if (expectedBytes >= 0 && data.size() >= expectedBytes) break;
    }
    if (expectedBytes >= 0 && data.size() != expectedBytes) return {{"ok", false}, {"error", "主机响应不完整"}};
    const int split=data.indexOf("\r\n\r\n");if(split<0)return {{"ok",false},{"error","主机响应不完整"}};
    QJsonParseError error;const auto reply=QJsonDocument::fromJson(data.mid(split+4),&error);
    if(error.error!=QJsonParseError::NoError||!reply.isObject())return {{"ok",false},{"error","主机响应格式错误"}};
    auto object=reply.object();
    // A paired RHRemote host explicitly rejected preparation. Preserve the
    // optional-helper fallback only for hosts without this API.
    if(path=="/v1/display/prepare" && object["ok"]==false)object["sizeError"]=true;
    return object;
}
inline QJsonObject diagnose(const QString& host,const QSslCertificate& pinned) {
    auto info=request(host,pinned,"/v1/network");
    if(!info["ok"].toBool())return info;
    auto result=info["result"].toObject();
    const auto ticket=request(host,pinned,"/v1/network/probe");
    if(!ticket["ok"].toBool()){result["mediaUdp"]="unavailable";result["probeError"]=ticket["error"];}
    else {
        const auto payload=ticket["result"].toObject();
        const auto token=payload["token"].toString().toLatin1();
        if(payload["udpPort"].toInt()!=47995||token.size()!=40||!token.startsWith("RHRNET1:"))return {{"ok",false},{"error","诊断响应无效"}};
        QUdpSocket udp;udp.setProxy(QNetworkProxy::NoProxy);udp.connectToHost(host,47995+(host=="127.77.0.2"?qEnvironmentVariableIntValue("RHREMOTE_TUNNEL_PORT_OFFSET"):0));
        if(udp.state()!=QAbstractSocket::ConnectedState&&!udp.waitForConnected(1200))result["mediaUdp"]="unreachable";
        else {
            udp.write(token);udp.waitForBytesWritten(200);
            if(udp.hasPendingDatagrams()||udp.waitForReadyRead(1200)){
                QByteArray reply;reply.resize(int(udp.pendingDatagramSize()));udp.readDatagram(reply.data(),reply.size());
                result["mediaUdp"]=reply==token?"reachable":"invalid_reply";
            }else result["mediaUdp"]="timeout";
        }
    }
    return {{"ok",true},{"result",result}};
}
}
