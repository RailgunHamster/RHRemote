#include "client/windows/overlay/app/gui/rhdisplaylaunch.h"
#include <cstdlib>
#include <QCoreApplication>

static void require(bool condition){if(!condition)std::abort();}
int main(int argc,char** argv){
    QCoreApplication app(argc,argv);
    const QString source="\\\\.\\DISPLAY25";
    require(RhDisplayLaunch::query(source)=="&rhrdisplay=%5C%5C.%5CDISPLAY25");
    for(const auto& bad:QStringList{"","bad","\\\\.\\DISPLAY0","\\\\.\\DISPLAY01","\\\\.\\display1","\\\\.\\DISPLAY1&mode=1",QString(32,'1'),source+QChar(0)}){
        require(!RhDisplayLaunch::valid(bad));require(RhDisplayLaunch::query(bad).isEmpty());
    }
    using Reply=RhDisplayLaunch::Reply;
    require(RhDisplayLaunch::acknowledge(source,source)==Reply::Selected);
    require(RhDisplayLaunch::acknowledge(source,{})==Reply::Legacy);
    require(RhDisplayLaunch::acknowledge({},source)==Reply::Invalid);
    require(RhDisplayLaunch::acknowledge(source,"\\\\.\\DISPLAY1")==Reply::Invalid);
    require(RhDisplayLaunch::acknowledge("bad","bad")==Reply::Invalid);
    const auto plain=RhDisplayLaunch::preparation("auto",{},1920,1080);
    require(plain["mode"]=="auto"&&plain["width"]==1920&&plain["height"]==1080&&!plain.contains("displayId"));
    for(bool virtualDisplay:{false,true}){
        QJsonObject hint{{"selected",QJsonObject{{"id","identity"},{"virtual",virtualDisplay},{"gdi","stale"},{"captureIndex",12}}}};
        auto selected=hint["selected"].toObject();
        for(const QJsonValue& flag:{QJsonValue(QJsonValue::Undefined),QJsonValue(false),QJsonValue(1),QJsonValue("true")}){
            selected["explicitSelection"]=flag;
            hint["selected"]=selected;
            require(RhDisplayLaunch::preparation("auto",hint,1920,1080)==plain);
        }
        selected["explicitSelection"]=true;
        hint["selected"]=selected;
        const auto fresh=RhDisplayLaunch::preparation("auto",hint,2520,1680);
        require(fresh["mode"]==(virtualDisplay?"virtual":"physical"));
        require(!fresh.contains("gdi")&&!fresh.contains("captureIndex"));
        require(virtualDisplay?!fresh.contains("displayId"):fresh["displayId"]=="identity");
        require(RhDisplayLaunch::preparation("virtual",hint,3840,2160)==RhDisplayLaunch::preparation("virtual",{},3840,2160));
    }
    require(RhDisplayLaunch::preparation("auto",{{"selected",QJsonObject{{"id",QString(513,'x')},{"explicitSelection",true}}}},1920,1080)==plain);
    int w=1920,h=1080;
    require(RhDisplayLaunch::desktopSize(false,3840,2160,w,h) && w==3840 && h==2160);
    require(RhDisplayLaunch::desktopSize(true,1920,1080,w,h) && w==3840 && h==2160);
    require(!RhDisplayLaunch::desktopSize(false,0,0,w,h) && w==3840 && h==2160);
    require(!RhDisplayLaunch::desktopSize(false,8192,8192,w,h));
    require(!RhDisplayLaunch::desktopSize(false,2559,1440,w,h));
    require(RhDisplayLaunch::desktopSize(false,1440,2560,w,h) && w==1440 && h==2560);

    auto answer=[](int width,int height,bool virt){
        return QJsonObject{{"ok",true},{"result",QJsonObject{{"selected",
            QJsonObject{{"width",width},{"height",height},{"virtual",virt}}}}}};
    };
    int requests=0;
    auto replaced=RhDisplayLaunch::prepareDesktop(plain,[&](const QJsonObject& body){
        require(body["width"]==1920 && body["height"]==1080);
        if(++requests==1){require(body["mode"]=="auto");return answer(3840,2160,false);}
        require(body["mode"]=="virtual" && !body.contains("displayId"));
        return answer(1920,1080,true);
    });
    require(requests==2 && replaced["ok"].toBool());
    auto remembered=answer(1920,1080,true);
    RhDisplayLaunch::rememberSelection(remembered,true);
    require(remembered["result"].toObject()["selected"].toObject()["explicitSelection"]==true);
    RhDisplayLaunch::rememberSelection(remembered,false);
    require(!remembered["result"].toObject()["selected"].toObject().contains("explicitSelection"));
    requests=0;
    const auto declined=RhDisplayLaunch::prepareDesktop(plain,[&](const QJsonObject&){
        ++requests;
        return QJsonObject{{"ok",false},{"sizeError",true},{"error","rejected"}};
    });
    require(requests==1 && declined["sizeError"]==true && declined["error"]=="rejected");
    for(bool virt:{false,true}){
        requests=0;
        auto good=RhDisplayLaunch::prepareDesktop(plain,[&](const QJsonObject&){++requests;return answer(1920,1080,virt);});
        require(requests==1 && good["ok"].toBool());
    }
    requests=0;
    auto bad=RhDisplayLaunch::prepareDesktop(plain,[&](const QJsonObject&){++requests;return answer(1280,720,true);});
    require(requests==2 && !bad["ok"].toBool() && bad["sizeError"].toBool());
    auto explicitMonitor=RhDisplayLaunch::preparation("physical",{},1920,1080);
    auto pinned=RhDisplayLaunch::prepareDesktop(explicitMonitor,[&](const QJsonObject&){return answer(2560,1440,false);});
    require(pinned["ok"].toBool());
    auto virtualMonitor=RhDisplayLaunch::preparation("virtual",{},1920,1080);
    auto refused=RhDisplayLaunch::prepareDesktop(virtualMonitor,[&](const QJsonObject&){return answer(1920,1080,false);});
    require(!refused["ok"].toBool() && refused["sizeError"].toBool());

    // A legacy Windows host can advertise an attached DXGI output without
    // a monitor device path. Matching dimensions do not make it capturable.
    auto forced=RhDisplayLaunch::preparation("auto",{},1024,768);
    auto display=[](QJsonValue id,bool virt,bool available){
        QJsonObject selected{{"width",1024},{"height",768},{"virtual",virt},{"available",available},
                             {"id",id},{"gdi","\\\\.\\DISPLAY1"},{"captureIndex",1}};
        return QJsonObject{{"ok",true},{"result",QJsonObject{{"selected",selected}}}};
    };
    for(const auto& candidate:{display("",false,true),display("  ",false,true),display(QJsonValue::Null,false,true),display("gone",false,false)}){
        requests=0;
        const auto fallback=RhDisplayLaunch::prepareDesktop(forced,[&](const QJsonObject& body){
            require(body["width"]==1024 && body["height"]==768);
            if(++requests==1){require(body["mode"]=="auto");return candidate;}
            require(body["mode"]=="virtual" && !body.contains("displayId"));
            return display("owned",true,true);
        });
        require(requests==2 && fallback==display("owned",true,true));
        requests=0;
        const auto unavailable=RhDisplayLaunch::prepareDesktop(explicitMonitor,[&](const QJsonObject&){++requests;return candidate;});
        require(requests==1 && !unavailable["ok"].toBool() && unavailable["sizeError"].toBool());
    }
    for(bool rejected:{true,false}){
        requests=0;
        const auto result=RhDisplayLaunch::prepareDesktop(forced,[&](const QJsonObject&){
            if(++requests==1)return display("",false,true);
            return rejected?QJsonObject{{"ok",false},{"error","driver missing"}}:display("",true,true);
        });
        require(requests==2 && result["ok"]==false && result["sizeError"]==true);
        require(result["error"].toString().contains("1024") && result["error"].toString().contains("768"));
        if(rejected)require(result["error"].toString().contains("driver missing"));
    }
    requests=0;
    const auto present=RhDisplayLaunch::prepareDesktop(forced,[&](const QJsonObject&){++requests;return display("monitor",false,true);});
    require(requests==1 && present==display("monitor",false,true));
    require(!RhDisplayLaunch::missingMonitor({{"gdi","rhrx11:desktop"},{"id",""}}));
}
