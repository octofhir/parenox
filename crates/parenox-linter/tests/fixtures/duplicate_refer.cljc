(ns duplicate-refer
  (:require
   [demo.common :refer [common common]]
   #?(:clj  [demo.platform :refer [dispatch jvm-only jvm-only]]
      :cljs [demo.platform :refer [dispatch js-only js-only]])
   [demo.splice :refer [again #?@(:clj [again] :cljs [otherwise])]]
   [demo.separate :refer [#?(:clj shared) #?(:cljs shared)]]))
