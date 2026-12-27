#pragma once
#include <QJsonObject>
#include <QString>
#include <QUrl>
#include "rhwindowsource.h"

// The acknowledgement means that the requested source will be resolved before
// capture creation. It is not a physical presentation or successful-capture ACK.
namespace RhDisplayLaunch {
enum class Reply { Legacy, Selected, Invalid };
inline bool x11(const QString& source) {
    const QString prefix=QStringLiteral("rhrx11:");
    if(!source.startsWith(prefix)||source.size()<=prefix.size()||source.size()>prefix.size()+128)return false;
    for(qsizetype i=prefix.size();i<source.size();++i){const auto c=source[i];if(!((c>='a'&&c<='z')||(c>='A'&&c<='Z')||(c>='0'&&c<='9')||c=='-'||c=='_'||c=='.'||c==':'))return false;}
    return true;
}
inline bool valid(const QString& gdi) {
    if(x11(gdi))return true;
    if(RhWindowSource::valid(gdi))return true;
    const QString prefix=QStringLiteral("\\\\.\\DISPLAY");
    if(!gdi.startsWith(prefix)||gdi.size()<=prefix.size()||gdi.size()>31||gdi[prefix.size()]=='0')return false;
    for(qsizetype i=prefix.size();i<gdi.size();++i)if(gdi[i]<'0'||gdi[i]>'9')return false;
    return true;
}
inline QString query(const QString& gdi) {
    return valid(gdi)?QStringLiteral("&rhrdisplay=")+QString::fromLatin1(QUrl::toPercentEncoding(gdi)):QString();
}
inline Reply acknowledge(const QString& requested,const QString& ack) {
    if(ack.isEmpty())return RhWindowSource::valid(requested)||x11(requested)?Reply::Invalid:Reply::Legacy;
    return valid(requested)&&requested==ack?Reply::Selected:Reply::Invalid;
}
inline QJsonObject preparation(const QString& mode,const QJsonObject& cached,int width,int height) {
    QJsonObject body{{"mode",mode},{"width",width},{"height",height}};
    const auto selected=cached["selected"].toObject();
    // Auto is a policy, not a pin to the last monitor. A new panel or orientation
    // must be matched again. Retain only a deliberate in-session override.
    const auto id=selected["id"].toString();
    if(mode=="auto" && selected["explicitSelection"].toBool() && !id.isEmpty() && id.size()<=512){
        const bool virtualDisplay=selected["virtual"].toBool();
        body["mode"]=virtualDisplay?"virtual":"physical";
        if(!virtualDisplay)body["displayId"]=id;
    }
    return body;
}
inline bool validDesktopSize(int width,int height) {
    return width>=320 && width<=8192 && height>=320 && height<=8192 &&
           width%2==0 && height%2==0 && qint64(width)*height<=64000000;
}
inline void rememberSelection(QJsonObject& reply,bool pinned) {
    if(!reply["ok"].toBool())return;
    auto data=reply["result"].toObject();
    auto selected=data["selected"].toObject();
    if(selected.isEmpty())return;
    if(pinned)selected["explicitSelection"]=true;
    else selected.remove("explicitSelection");
    data["selected"]=selected;
    reply["result"]=data;
}
// Resolve once, before decoder selection. Saved manual values are never
// overwritten in the profile when a user changes monitors.
inline bool desktopSize(bool manual,int screenWidth,int screenHeight,int& width,int& height) {
    const int w=manual?width:screenWidth;
    const int h=manual?height:screenHeight;
    if(!validDesktopSize(w,h))return false;
    width=w;
    height=h;
    return true;
}
// Legacy Windows hosts can report a forced output as available even with
// an empty monitorDevicePath. An omitted id on an older protocol is distinct
// from a host explicitly telling us that there is no monitor.
inline bool missingMonitor(const QJsonObject& selected) {
    if(x11(selected["gdi"].toString()))return false;
    const auto id=selected.value("id");
    return selected["available"]==false || id.isNull() ||
           (id.isString() && id.toString().trimmed().isEmpty());
}
template<class Send>
inline QJsonObject prepareDesktop(QJsonObject body,Send send) {
    auto reply=send(body);
    if(!reply["ok"].toBool())return reply;
    const auto missing=[&](){
        return missingMonitor(reply["result"].toObject()["selected"].toObject());
    };
    const bool noMonitor=missing();
    if(body["mode"]=="physical"){
        if(noMonitor)return {{"ok",false},{"sizeError",true},{"error",QStringLiteral("主机所选显示器不可用，请刷新列表或选择虚拟屏")}};
        return reply;
    }
    const auto matches=[&](){
        const auto selected=reply["result"].toObject()["selected"].toObject();
        if(x11(selected["gdi"].toString()))return true;
        return !missingMonitor(selected) && selected["width"]==body["width"] && selected["height"]==body["height"] &&
               (body["mode"]!="virtual" || selected["virtual"].toBool());
    };
    // Older hosts may return a mismatched physical fallback in auto mode.
    // Request an owned display once and never stream a silently scaled fallback.
    if(!matches() && body["mode"]=="auto"){
        body["mode"]="virtual";
        body.remove("displayId");
        reply=send(body);
    }
    if(!reply["ok"].toBool() || !matches()){
        const auto error=reply["error"].toString();
        if(noMonitor || missing()){
            auto message=QStringLiteral("主机没有可用的显示器，无法建立 %1 × %2 虚拟屏。请检查主机的虚拟显示驱动或连接显示器。")
                .arg(body["width"].toInt()).arg(body["height"].toInt());
            if(!error.isEmpty())message+=" "+error;
            return {{"ok",false},{"sizeError",true},{"error",message}};
        }
        return {{"ok",false},{"sizeError",true},{"error",error.isEmpty()
          ?QStringLiteral("主机无法提供 %1 × %2 的匹配屏幕").arg(body["width"].toInt()).arg(body["height"].toInt()):error}};
    }
    return reply;
}
}
