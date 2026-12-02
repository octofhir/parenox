(ns sample.portable
  (:require [lib.common :as common]
            [lib.idle :as idle]
            #?(:clj [lib.jvm :as platform]
               :cljs [lib.js :as platform])
            #?@(:clj [[lib.jvm.extra :as extra]]
                :cljs [])))

#?(:cljs [::common/seen (platform/run)]
   :clj (extra/run))
